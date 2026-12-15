//! Access control version 2 (`docs/access-control.md`): a policy file of groups and deny / only / allow rules, compiled
//! to Cedar policies and decided by Cedar's authorizer. Deny always wins (Cedar: a `forbid` beats any `permit`), so the
//! order of rules doesn't matter.
//!
//! Subjects (`who`) are `<tab>@<node>`, `-@<node>`, `plugin:<name>@<node>` or `person:<handle>`; targets (`to`) are
//! those, or `tool:<name>@<node>`, `command:<name>@<node>`, `sync:<bundle>@<node>`, `channel:<name>`, `service:<name>[/<owner>/…]`,
//! `page:<space>/<path>`, `app:<space>/<name>`, `host:<name>[:<port>]` (an internet host a role's agents may
//! `connect` to, asked by the egress plugin), `endpoint:<label>` (a webhook endpoint whose settings an agent may `read`
//! or `write`). `*` matches any run of characters; `group:<name>` names a group of
//! patterns, `team:<name>` a team of the tenant (with its sub-teams), `role:admin` its admins, `owned-by:person:<h>` and
//! `owned-by:team:<t>` what someone owns, `owner` (in `to`) whatever the subject's owner owns, and `outside` an agent
//! that isn't a member of the tenant deciding. A pattern matches people only if it says so (`person:…`, `team:…`,
//! `role:…`): a bare `*` in `who` is every agent. People, teams and owners: `docs/sso.md`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::str::FromStr;

use cedar_policy::{
    Authorizer, Context, Decision, Entities, Entity, EntityId, EntityTypeName, EntityUid, Policy, PolicyId, PolicySet,
    Request, RestrictedExpression,
};
use serde::{Deserialize, Serialize};

use crate::directory::Fleet;

/// The channel of mentions and shares, whose events carry people's addresses (`mentions.rs`): see
/// `Compiled::people_refusal`.
pub const PEOPLE_CHANNEL: &str = "channel:people";
/// What happened to people's sign-ins and access, with their addresses, client addresses and devices (sc-8997).
pub const SECURITY_CHANNEL: &str = "channel:security";
/// Channels only a plugin an `allow` rule names exactly may subscribe to (`Compiled::people_refusal`).
pub const PRIVATE_CHANNELS: &[&str] = &[PEOPLE_CHANNEL, SECURITY_CHANNEL];
/// Channels whose events reach each agent only when they're its own (`route::events::may_have_event`): open to all.
const FILTERED_CHANNELS: &[&str] = &["channel:session.status", "channel:access", "channel:secrets"];

/// The services whose paths name an owner first when a policy doesn't say (`owner_paths:`): inbox services, where
/// `service:<name>/<handle>/…` is that person's mail.
pub const DEFAULT_OWNER_PATHS: &[&str] = &["inbox", "mail", "quietdeck"];

/// What an agent may do, by the built-in default, to what the tenant itself owns (its services' nodes: sign-in, pages,
/// the AI auth hub) when the agent isn't the tenant's own, once the tenant has more than one person: look, open a shared
/// tool (`use_tool`), and say something, delivered to a session as outside data ([`Compiled::outside_to_tenant`]).
/// Each tool call (`call`) and each run of a shared command (`run`) there runs with the tenant's reach, so it takes a
/// rule; so does starting, attaching to, steering, answering for or closing its sessions (sc-9040 review). A sensitive
/// tool there (a browser, writable folders) is left out too: it takes a rule with `confirm_sensitive: true` (sc-9039).
pub const TENANT_SHARED_VERBS: &[&str] = &["read", "use_tool", "message"];

/// Cedar refuses to decide ("recursion limit reached") when little of the thread's stack is left, so a decision made
/// deep in a call (an access check inside an event's delivery inside a request) failed for want of stack, not of a rule.
/// Evaluating a policy takes several hundred KiB: it gets a fresh 2 MiB segment whenever less than 1 MiB is left.
fn with_stack<T>(f: impl FnOnce() -> T) -> T {
    stacker::maybe_grow(1024 * 1024, 2 * 1024 * 1024, f)
}

/// What a subject may do.
pub const VERBS: &[&str] = &[
    "message",
    "use_tool",
    "call",
    "run",
    "sync",
    "read",
    "subscribe",
    "publish",
    "start",
    "attach",
    "answer",
    "close",
    "command",
    "interrupt",
    "sign_in",
    "admin",
    "write",
    "connect",
    // Opening one page to a named person (`shares.rs`).
    "share",
    // Handing a node a secret a person sealed on their device (`secret_put.rs`), on `secret:<name>@<node>`.
    "put_secret",
    // Emailing a page to a person who turned pages by email on (`pages::email`), on `page:<space>/<folder>`.
    "email",
    // Letting a session carry on on the overflow account, paid with extra usage (`overflow::set`, sc-12809), on the
    // session. Asked of the person each time unless their `ask:` rules say otherwise for `spend`.
    "spend",
];

/// One string or a list of them.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl OneOrMany {
    pub fn items(&self) -> Vec<String> {
        match self {
            OneOrMany::One(s) => vec![s.clone()],
            OneOrMany::Many(v) => v.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub who: OneOrMany,
    pub can: OneOrMany,
    /// Targets; absent means every target.
    #[serde(default)]
    pub to: Option<OneOrMany>,
    /// Subjects the rule doesn't apply to, even though `who` matches them (a runner beside a restricted agent).
    #[serde(default)]
    pub except: Option<OneOrMany>,
    /// A note saying why, shown by `acl explain`.
    #[serde(default)]
    pub why: Option<String>,
    /// When the rule stops applying: `2026-12-31` (the start of that day, UTC) or `2026-12-31T18:00:00Z`. A grant
    /// with an expiry; after it, the rule is as if it weren't there.
    #[serde(default)]
    pub until: Option<String>,
    /// An `allow` that may give a sensitive tool (a shared browser, writable shared folders) to someone else's agents
    /// (sc-9039). Without it, the rule leaves those requests out: it allows them only for the tool owner's own agents.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub confirm_sensitive: bool,
}

/// A role: the agents of one Unix user with its own node (or a few), named so the policy can say how it's activated.
/// `activation: window` gives it no rights at all until the person approves a window (`fleetlayer role activate`), and
/// its rules apply only until the window ends: the admin window, or "sudo mode".
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RoleDef {
    /// Its agents: patterns on its node, `*@admin` (its sessions, shell and plugins).
    pub who: OneOrMany,
    /// `always` (the default: rules decide, as for any agent) or `window`.
    #[serde(default)]
    pub activation: Option<String>,
    /// The longest window the person may approve (`1d` by default); a request for longer is refused.
    #[serde(default)]
    pub longest: Option<String>,
    /// Who may ask for a window and close one early, besides the role's own agents.
    #[serde(default)]
    pub asked_by: Option<OneOrMany>,
    /// A note saying what the role is for.
    #[serde(default)]
    pub why: Option<String>,
}

impl RoleDef {
    pub fn windowed(&self) -> bool {
        self.activation.as_deref() == Some("window")
    }

    /// The longest window, in milliseconds.
    pub fn longest_ms(&self) -> i64 {
        self.longest.as_deref().and_then(|l| parse_duration_ms(l).ok()).unwrap_or(86_400_000)
    }
}

/// A rule's `until:` in milliseconds since the epoch: a date (the start of that day, UTC) or a timestamp with its
/// offset.
pub fn parse_until(s: &str) -> anyhow::Result<i64> {
    let s = s.trim();
    if let Ok(t) = s.parse::<jiff::Timestamp>() {
        return Ok(t.as_millisecond());
    }
    if s.parse::<jiff::civil::Date>().is_ok()
        && let Ok(t) = format!("{s}T00:00:00Z").parse::<jiff::Timestamp>()
    {
        return Ok(t.as_millisecond());
    }
    anyhow::bail!("until: {s:?} isn't a date (2026-12-31) or a timestamp with its offset (2026-12-31T18:00:00Z)")
}

/// The condition a rule's `until:` adds (`&& context.now < …`), or nothing.
fn until_cond(r: &Rule) -> anyhow::Result<String> {
    Ok(match &r.until {
        Some(u) => format!(" && context.now < {}", parse_until(u)?),
        None => String::new(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Limit {
    pub who: OneOrMany,
    #[serde(default)]
    pub messages_per_hour: Option<u32>,
    #[serde(default)]
    pub distinct_recipients_per_hour: Option<u32>,
    /// Sessions it may start or resume through the control plane in any hour.
    #[serde(default)]
    pub starts_per_hour: Option<u32>,
    /// Sessions it may start or resume through the control plane in any 24 hours.
    #[serde(default)]
    pub starts_per_day: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AuditRules {
    #[serde(default)]
    pub deny: Vec<Rule>,
    #[serde(default)]
    pub only: Vec<Rule>,
}

/// An `ask` rule: allowed once the person approves; an approval holds for `for`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AskRule {
    pub who: OneOrMany,
    pub can: OneOrMany,
    #[serde(default)]
    pub to: Option<OneOrMany>,
    #[serde(default)]
    pub except: Option<OneOrMany>,
    /// How long an approval holds: `10m`, `2h`, `30d`, or `once`: one use, with the same arguments (a tool call through
    /// the MCP gate; for anything else, one use).
    #[serde(rename = "for")]
    pub hold: String,
    /// Who decides its requests (sc-10116): `owner` (the default: the owner of what it's about, or the asking agent's
    /// owner, or the tenant's admins when neither is a person or team), `admins`, `team:<name>` or `person:<handle>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approvers: Option<String>,
}

/// An approval `for: once`: held as 0 milliseconds, the strictest hold.
pub const ONCE: i64 = 0;

/// `10m`, `2h`, `30d` in milliseconds; `once` is [`ONCE`].
pub fn parse_duration_ms(s: &str) -> anyhow::Result<i64> {
    let s = s.trim();
    if s == "once" {
        return Ok(ONCE);
    }
    let (n, unit) = s.split_at(s.len().saturating_sub(1));
    let n: i64 = n.parse().map_err(|_| anyhow::anyhow!("{s:?} isn't like 10m, 2h, 30d or once"))?;
    Ok(n * match unit {
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => anyhow::bail!("{s:?} isn't like 10m, 2h, 30d or once"),
    })
}

/// A `to:` term for a session on another node than the caller's, as the link says which node each is on (sc-11020).
/// Two nodes on one computer (two Unix users) are two nodes: the node is the trust boundary.
pub const ANOTHER_MACHINE: &str = "another-machine";

/// The node a `<name>@<node>` subject is on; None for a person, anything else without one, and a session on a connected
/// fleet (`<tab>@<node>@<fleet>`), whose messages go only through pairs an admin set up (`peer_msgs`), asked there.
fn node_of(subject: &str) -> Option<&str> {
    match subject.split('@').collect::<Vec<_>>()[..] {
        [_, node] if !node.is_empty() => Some(node),
        _ => None,
    }
}

/// Whether `target` is on another node than `who`; false unless both are on one.
pub fn on_another_node(who: &str, target: &str) -> bool {
    matches!((node_of(who), node_of(target)), (Some(a), Some(b)) if a != b)
}

/// Fleetlayer's default `ask:` when a policy leaves it out: on by default, the safe start for a fleet you don't know
/// yet. A fleet of autonomous agents writes `ask: []`.
///
/// The hosted service sums these rules up in one line on a plane's card, before its owner signs a policy of their own:
/// a change here changes that line.
pub fn default_ask() -> Vec<AskRule> {
    let rule = |can: &[&str], hold: &str| AskRule {
        who: OneOrMany::One("*".into()),
        can: OneOrMany::Many(can.iter().map(|c| c.to_string()).collect()),
        to: None,
        except: None,
        hold: hold.into(),
        approvers: None,
    };
    vec![
        rule(&["start", "attach", "answer", "close"], "10m"),
        // Each slash command typed into a session, with the command in front of the person.
        rule(&["command"], "once"),
        // Each Esc or send-now pressed in another session for an agent, with the session in front of the person.
        rule(&["interrupt"], "once"),
        rule(&["use_tool", "sync", "admin", "write", "connect", "put_secret"], "30d"),
        // Each run of a shared command on another machine, with the program and arguments it will run in front of
        // the person.
        rule(&["run"], "once"),
        // Each page an agent opens to a person, with the page and the person in front of the person asked.
        rule(&["share"], "once"),
        // Each session an agent lets spend extra usage on the overflow account (sc-12809): it's the person's money.
        spend_ask(),
        // A message to a session on another node (sc-11020): asked once for each pair of nodes, in each direction, and
        // held while it's used; replies and a child's word to its parent never ask (`authz::decide_in`).
        AskRule { to: Some(OneOrMany::One(ANOTHER_MACHINE.into())), ..rule(&["message"], "30d") },
        // Each read of a person's signed-in browser for cookies is its own approval (the cookies plugin asks before
        // it reads; the shortest hold of the rules that match wins).
        AskRule { to: Some(OneOrMany::One("sync:cookies-from-browser/*".into())), ..rule(&["sync"], "once") },
    ]
}

/// Asking the person each time an agent lets a session spend extra usage (sc-12809). [`Compiled::ask_for_in`] asks it
/// too whenever no rule of the policy's own covers the caller and target, so an `ask:` list written before the verb
/// existed, or one about other agents, never stops the asking; a rule of theirs that covers it decides its hold.
fn spend_ask() -> AskRule {
    AskRule {
        who: OneOrMany::One("*".into()),
        can: OneOrMany::One("spend".into()),
        to: None,
        except: None,
        hold: "once".into(),
        approvers: None,
    }
}

/// Fleetlayer's default `ask:` rules for machines (sc-9206), one pair per provisioner's tool (`machines` unless its
/// `tool:` says otherwise): each create, resume or wake spends money, so each is asked; extending, pausing (with or
/// without waiting) and destroying are asked too, but not of the machine's owners.
pub fn default_machine_asks(provisioners: &[Provisioner]) -> Vec<AskRule> {
    let mut tools: Vec<&str> = provisioners.iter().map(Provisioner::tool).collect();
    tools.sort_unstable();
    tools.dedup();
    let to = |tool: &str, methods: &[&str]| -> Option<OneOrMany> {
        Some(OneOrMany::Many(methods.iter().map(|m| format!("tool:{tool}/{m}/*@*")).collect()))
    };
    let rule = |to: Option<OneOrMany>, except: Option<OneOrMany>| AskRule {
        who: OneOrMany::One("*".into()),
        can: OneOrMany::One("call".into()),
        to,
        except,
        hold: "once".into(),
        // Machines cost the tenant money: its admins decide, whoever owns the provisioner (sc-10116).
        approvers: Some("admins".into()),
    };
    tools
        .into_iter()
        .flat_map(|t| {
            [
                rule(to(t, &["create", "resume", "wake"]), None),
                rule(
                    to(t, &["extend", "pause", "pause-force", "destroy"]),
                    Some(OneOrMany::One("machine-owner".into())),
                ),
            ]
        })
        .collect()
}

/// The policy of a tenant with no policy applied: agents allowed, people their own things, and Fleetlayer's default
/// `ask:` rules, so a new fleet asks before sensitive actions.
/// The sign-in service's client name for Fleetlayer's phone app (`apps/mobile`'s `client_id`), which every person may
/// sign in to by the built-in default.
pub const PHONE_APP: &str = "service:mobile";

pub const BUILTIN: &str = "# Built-in default: no policy is applied.\nversion: 2\ndefault: allow\n";

/// A host an agent may connect to, after `host:`: a lower-case DNS name or an IP address, with an optional `:<port>`
/// (`[v6]:<port>` for IPv6 with a port). The egress plugin normalises names before asking.
pub fn valid_host_target(h: &str) -> bool {
    let (name, port) = match h.strip_prefix('[') {
        Some(rest) => match rest.split_once(']') {
            Some((v6, "")) => (v6, None),
            Some((v6, p)) => match p.strip_prefix(':') {
                Some(p) => (v6, Some(p)),
                None => return false,
            },
            None => return false,
        },
        None if h.parse::<std::net::Ipv6Addr>().is_ok() => (h, None),
        None => match h.rsplit_once(':') {
            Some((n, p)) => (n, Some(p)),
            None => (h, None),
        },
    };
    if let Some(p) = port
        && !p.parse::<u16>().is_ok_and(|p| p > 0)
    {
        return false;
    }
    if name.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    !name.is_empty()
        && name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        })
}

/// What an approval is held for: one target, except pages, approved per space (`page:<space>/*`).
pub fn approval_target(target: &str) -> String {
    match target.strip_prefix("page:").and_then(|rest| rest.split_once('/')) {
        Some((space, _)) => format!("page:{space}/*"),
        None => target.to_string(),
    }
}

/// `plugin:<name>@<node>` naming one plugin on one node, as (name, node).
fn one_plugin(s: &str) -> Option<(&str, &str)> {
    s.strip_prefix("plugin:")
        .and_then(|r| r.split_once('@'))
        .filter(|(name, node)| crate::link::valid_command_name(name) && crate::link::valid_command_name(node))
}

/// The policy file, version 2.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyFile {
    pub version: u32,
    pub default: String,
    /// What people may do when no rule says: `own` (the default: anything to their own things; read, chat in and start
    /// sessions on their teams'),
    /// `deny` or `allow`. `default:` keeps deciding for agents.
    #[serde(default)]
    pub default_people: Option<String>,
    /// `deny` refuses every action by or to this tenant's member agents that are members of another tenant too.
    #[serde(default)]
    pub agents_elsewhere: Option<String>,
    #[serde(default)]
    pub groups: BTreeMap<String, Vec<String>>,
    /// Who owns what, for things whose owner isn't known otherwise (spaces of pages, apps): a pattern and its owner
    /// (`person:<handle>` or `team:<name>`). The most specific (longest) matching pattern wins.
    #[serde(default)]
    pub owners: BTreeMap<String, String>,
    /// The services whose targets name their owner first, `service:<name>/<owner>/<path>`: `<owner>` is a person's
    /// handle or `team:<name>`, and owns it. Every other service's targets have no owner, whatever their path holds.
    /// Absent: [`DEFAULT_OWNER_PATHS`]; `[]`: none.
    #[serde(default)]
    pub owner_paths: Option<Vec<String>>,
    #[serde(default)]
    pub deny: Vec<Rule>,
    #[serde(default)]
    pub only: Vec<Rule>,
    #[serde(default)]
    pub allow: Vec<Rule>,
    /// Subjects whose messages are delivered as outside data.
    #[serde(default)]
    pub untrusted: Vec<String>,
    #[serde(default)]
    pub limits: Vec<Limit>,
    /// Rules that record what they would refuse, without refusing it.
    #[serde(default)]
    pub audit: AuditRules,
    /// Allowed once the person approves. Absent: Fleetlayer's defaults ([`default_ask`]); `[]`: never ask.
    #[serde(default)]
    pub ask: Option<Vec<AskRule>>,
    /// Requests that must say why (one line, recorded in the audit log). None by default.
    #[serde(default)]
    pub justify: Vec<Rule>,
    /// Named roles, and how each is activated (`activation: window` for the admin window).
    #[serde(default)]
    pub roles: BTreeMap<String, RoleDef>,
    /// Nodes that may make nodes for machines (the machines plugin, sc-9206), and within what.
    #[serde(default)]
    pub provisioners: Vec<Provisioner>,
    /// Plugins that may read transcripts for the people signed in to them, each `plugin:<name>@<node>` exactly (the
    /// dashboard, sc-10439). Off unless named: no rule, default or pattern grants it, since every process of that
    /// node's Unix user can then read as any person the plugin serves.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub act_for_people: Vec<String>,
    /// The mail plugins that may send the fleet's emails (pages by email, sc-12226), each `plugin:<name>@<node>`
    /// exactly, tried in order. Off unless named: a plugin declares its own roles, so anyone who can run a plugin on
    /// any node could otherwise claim to be the mailer and receive pages and people's addresses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mailers: Vec<String>,
}

/// One provisioner: its node (a Unix user of its own, with no sessions and no harness), the tool agents call it
/// through, and per profile the node names it may make and the team that owns them.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Provisioner {
    pub node: String,
    /// The shared tool whose allowed calls it cites (`machines` unless said).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    pub profiles: BTreeMap<String, ProvisionProfile>,
    /// How many of its nodes may exist at once.
    pub max: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProvisionProfile {
    /// The node names it may make: a prefix and `*` (`build-*`).
    pub names: String,
    /// The team that owns them (`team:<this>`).
    pub team: String,
}

impl Provisioner {
    pub fn tool(&self) -> &str {
        self.tool.as_deref().unwrap_or("machines")
    }
}

/// `tool:<tool>/<method>/<machine>[/…]@<provisioner>`: a call on a provisioner's tool that names a machine, as
/// (tool, method, machine, provisioner).
pub fn machine_target(target: &str) -> Option<(&str, &str, &str, &str)> {
    let rest = target.strip_prefix("tool:")?;
    let (path, prov) = rest.rsplit_once('@')?;
    let mut parts = path.split('/');
    let (tool, method, machine) = (parts.next()?, parts.next()?, parts.next()?);
    (!tool.is_empty() && !method.is_empty() && !machine.is_empty()).then_some((tool, method, machine, prov))
}

/// Check a justification: one line of plain text, 16 to 1000 characters, nothing hidden (after Rack Gateway's).
pub fn check_justification(text: &str) -> Result<(), String> {
    for c in text.chars() {
        if c == '\n' || c == '\r' || c == '\t' {
            return Err("a justification is one line of plain text".into());
        }
        if c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
        {
            return Err(format!("a justification can't hold hidden or control characters (it has {:?})", c));
        }
    }
    let n = text.trim().chars().count();
    if n < 16 {
        return Err(format!(
            "the justification is too short ({n} characters, at least 16): say why, and what it's for"
        ));
    }
    if n > 1000 {
        return Err(format!("the justification is too long ({n} characters, at most 1000)"));
    }
    Ok(())
}

/// A decision, with the rules that made it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Decided {
    pub allowed: bool,
    /// The rules behind it (`deny[0]`, `only[1]`, `allow[2]`, `default`), with their notes.
    pub because: Vec<String>,
    /// Audit rules that would have refused it.
    pub audit_would_deny: Vec<String>,
    /// A `deny` rule refused it (not an `only` list or no rule allowing it): what refuses under every name a session
    /// goes by (`authz::check_names`).
    pub deny_rule: bool,
    /// Refused only because no rule allows it: no `deny`, `only` or membership refusal. A share (`shares.rs`) may
    /// fill exactly this gap, never override a rule.
    pub unmatched: bool,
    /// Refused only because the default leaves out a sensitive tool for someone else's agent (sc-9039): an `ask:`
    /// rule that covers it may still put it to the person, as a strong approval.
    pub left_out: bool,
}

/// A compiled policy, ready to decide.
pub struct Compiled {
    pub file: PolicyFile,
    enforced: PolicySet,
    audit: PolicySet,
    notes: HashMap<String, String>,
    uses_children: bool,
    /// Its rules for single sessions (`crate::session_rules`): what an admin signs for nodes while names are sealed.
    pub sessions: fleetlayer_protocol::session_rules::Rules,
}

/// The patterns under any of `keys` (a string or a list of them), anywhere in a policy as JSON.
fn collect_names(v: &serde_json::Value, keys: &[&str], out: &mut Vec<String>) {
    match v {
        serde_json::Value::Object(o) => {
            for (k, x) in o {
                match x {
                    serde_json::Value::String(s) if keys.contains(&k.as_str()) => out.push(s.clone()),
                    serde_json::Value::Array(a)
                        if keys.contains(&k.as_str()) && a.iter().all(serde_json::Value::is_string) =>
                    {
                        out.extend(a.iter().filter_map(|t| t.as_str().map(String::from)))
                    }
                    _ => collect_names(x, keys, out),
                }
            }
        }
        serde_json::Value::Array(a) => a.iter().for_each(|x| collect_names(x, keys, out)),
        _ => {}
    }
}

/// [`fleetlayer_protocol::session_rules::names_some_sessions`], on `side`. `children` isn't one: the control plane
/// decides it by session ID, which it reads whether names are sealed or not.
fn names_some_sessions(pattern: &str, node: Option<&str>, side: Side) -> bool {
    fleetlayer_protocol::session_rules::names_some_sessions(pattern, node, side == Side::To)
}

/// Whether a JSON value holds the string `term` anywhere (a policy file's rules, for a term like `children`).
fn mentions(v: &serde_json::Value, term: &str) -> bool {
    match v {
        serde_json::Value::String(s) => s == term,
        serde_json::Value::Array(a) => a.iter().any(|x| mentions(x, term)),
        serde_json::Value::Object(o) => o.values().any(|x| mentions(x, term)),
        _ => false,
    }
}

fn quote(s: &str) -> String {
    // A Cedar string literal: escape backslashes and quotes. In `like` patterns `*` is the wildcard (patterns here use
    // `*` the same way), and a literal `*` can't be written, which these names never need.
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The tenant a decision is made in, with the deployment's membership (`directory.rs`). Without one, nobody's
/// membership is checked and only `owners:` and `service:` paths say who owns what (`acl explain --policy`, tests).
#[derive(Clone, Copy)]
pub struct Scope<'a> {
    pub fleet: &'a Fleet,
    pub tenant: &'a crate::directory::Tenant,
    /// Every session the request reaches was started by whoever asks, each by its own newest start: what
    /// `children` in `to` matches (`authz::child_fact`). Worked out only when a policy uses `children`.
    pub child: bool,
    /// The tenant whose credentials the request came with (the asking node's, or a send token's), when known: a
    /// service sending as itself (`service:<name>`) is a member only of its token's tenant, so another tenant's token
    /// of the same name never counts as this tenant's service (sc-9040 review). None: decided by name alone (`acl`
    /// offline, tests, decisions whose subject is never a service).
    pub home: Option<&'a str>,
    /// The request gives a sensitive tool to someone else's agent (`sensitive::hit`): only `allow` rules with
    /// `confirm_sensitive: true` allow it (sc-9039).
    pub sensitive: bool,
    /// Whose names are sealed, so that rules for single sessions are read by their node parts (`session_rules`).
    pub sealed: crate::session_rules::Sealed<'a>,
    /// Read `allow` rules for single sessions as matching no session whose tab the plane can't read: whether one is
    /// needed (`session_rules`, `needsAllow`).
    pub strict: bool,
    /// Read every rule for single sessions the way that lets least through: where no node will check the rest.
    pub hard: bool,
}

impl<'a> Scope<'a> {
    pub fn new(fleet: &'a Fleet, tenant: &'a crate::directory::Tenant) -> Scope<'a> {
        Scope {
            fleet,
            tenant,
            child: false,
            home: None,
            sensitive: false,
            sealed: Default::default(),
            strict: false,
            hard: false,
        }
    }

    /// [`Scope::new`] for a request made with `home`'s credentials.
    pub fn from_home(fleet: &'a Fleet, tenant: &'a crate::directory::Tenant, home: Option<&'a str>) -> Scope<'a> {
        Scope {
            fleet,
            tenant,
            child: false,
            home,
            sensitive: false,
            sealed: Default::default(),
            strict: false,
            hard: false,
        }
    }

    /// Whether `name` is a member of this scope's tenant: [`crate::directory::Tenant::is_member`], except that a
    /// service sending as itself is one only when its token's tenant (`home`) is this one.
    pub fn member(&self, name: &str) -> bool {
        if crate::directory::is_service_sender(name) && self.home.is_some_and(|h| h != self.tenant.id) {
            return false;
        }
        self.tenant.is_member(self.fleet, name)
    }
}

/// What an owner is written as: `person:<handle>` or `team:<name>`.
fn valid_owner(o: &str) -> bool {
    o.strip_prefix("person:").or_else(|| o.strip_prefix("team:")).is_some_and(valid_slug)
}

/// A handle, team or role name: a lowercase slug of at most 64 characters, with no `@` (so it can't clash with
/// `<tab>@<node>`). A pattern may hold `*`.
fn valid_slug_pattern(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 64
        && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-' | '*'))
}

fn valid_slug(n: &str) -> bool {
    !n.contains('*') && valid_slug_pattern(n)
}

/// The Cedar condition for one `who` or `to` term against `var` (`principal` or `resource`).
fn term(var: &str, t: &str, groups: &BTreeMap<String, Vec<String>>) -> anyhow::Result<String> {
    let subject = var == "principal";
    if let Some(g) = t.strip_prefix("group:") {
        anyhow::ensure!(groups.contains_key(g), "unknown group {g}");
        return Ok(format!("{var} in Group::{}", quote(g)));
    }
    if let Some(o) = t.strip_prefix("owned-by:") {
        anyhow::ensure!(valid_owner(o), "{t:?} isn't owned-by:person:<handle> or owned-by:team:<name>");
        return Ok(format!("{var}.owner == {}", quote(o)));
    }
    if let Some(team) = t.strip_prefix("team:") {
        anyhow::ensure!(valid_slug(team), "{t:?}: {team:?} isn't a team's name");
        return Ok(format!("{var} in Team::{}", quote(team)));
    }
    if let Some(role) = t.strip_prefix("role:") {
        anyhow::ensure!(matches!(role, "admin" | "member"), "{t:?}: roles are admin and member");
        return Ok(format!("{var} in Role::{}", quote(role)));
    }
    if t == "owner" {
        anyhow::ensure!(!subject, "`owner` names targets: use it in `to`, not `who`");
        return Ok("context.same_owner".into());
    }
    if t == "children" {
        anyhow::ensure!(!subject, "`children` names targets: use it in `to`, not `who`");
        return Ok("context.child".into());
    }
    if t == ANOTHER_MACHINE {
        anyhow::ensure!(!subject, "`another-machine` names targets: use it in `to`, not `who`");
        return Ok("context.another_machine".into());
    }
    if t == "machine-owner" {
        // Who owns the machine a provisioner call names (sc-9206), on either side of a rule.
        return Ok("context.machine_owner".into());
    }
    if let Some(m) = t.strip_prefix("machine:") {
        let (prov, profile) = m.split_once('/').unwrap_or((m, "*"));
        anyhow::ensure!(
            crate::link::valid_command_name(prov) && (profile == "*" || valid_slug(profile)),
            "{t:?} isn't machine:<provisioner>/<profile> (or /*)"
        );
        return Ok(format!("{var} in Machine::{}", quote(&format!("{prov}/{profile}"))));
    }
    if t == "outside" {
        return Ok(format!("{var}.outside"));
    }
    if t == OUTSIDE_AGENT {
        return Ok(format!("{var}.outside_agent"));
    }
    if t == "*" {
        // In `who`, a bare `*` means every agent, never people.
        return Ok(if subject { "!principal.person".into() } else { "true".into() });
    }
    anyhow::ensure!(
        valid_pattern(t),
        "{t:?} isn't <tab>@<node>, person:/team:/role:…, tool:/sync:/channel:/service:/page:/app:/host:/endpoint:…, \
         group:…, owned-by:…, owner, outside, outside-agent or *"
    );
    if let Some(h) = t.strip_prefix("person:") {
        anyhow::ensure!(valid_slug_pattern(h), "{t:?}: {h:?} isn't a handle");
    }
    if subject && !t.starts_with("person:") {
        return Ok(format!("(!principal.person && principal.name like {})", quote(t)));
    }
    Ok(format!("{var}.name like {}", quote(t)))
}

pub fn valid_pattern(p: &str) -> bool {
    p == "*"
        || (p.contains('@') && !p.starts_with("person:"))
        || ["channel:", "group:", "person:", "service:", "page:", "app:", "host:", "endpoint:"]
            .iter()
            .any(|k| p.starts_with(k) && p.len() > k.len())
}

fn any(var: &str, terms: &[String], groups: &BTreeMap<String, Vec<String>>) -> anyhow::Result<String> {
    if terms.is_empty() {
        return Ok("false".into());
    }
    let parts: Vec<String> = terms.iter().map(|t| term(var, t, groups)).collect::<anyhow::Result<_>>()?;
    Ok(format!("({})", parts.join(" || ")))
}

/// The term that names every outside agent (sc-12800): the one class term that takes them in.
pub const OUTSIDE_AGENT: &str = "outside-agent";

/// Whether term `t` names outside agents explicitly, so a permit may take one in (sc-12800): `outside-agent`, or a
/// `<name>@<label>` pattern whose part after the `@` has no wildcard (`kiwi@muse`, `*@muse`). Bare `*`, `*@*`,
/// `kiwi@mu*`, groups, `owned-by:`, `owner`, teams, roles and `outside` never do: an outside agent isn't one of the
/// person's agents, and gets only what a rule names it for. Forbids, `untrusted:` and limits match as ever.
fn names_outside_agents(t: &str) -> bool {
    if t == OUTSIDE_AGENT {
        return true;
    }
    if t.starts_with("person:") || t.contains(':') || t.matches('@').count() != 1 {
        return false;
    }
    let (_, node) = t.rsplit_once('@').unwrap_or_default();
    !node.is_empty() && !node.contains(['*', '?'])
}

/// The condition for `var` (an outside agent) in a permit: one of `terms` names it. Outside agents' names are compared
/// lower-cased, as their labels and names are kept.
fn names_outside_agent(var: &str, terms: &[String]) -> String {
    let parts: Vec<String> =
        terms
            .iter()
            .filter(|t| names_outside_agents(t))
            .map(|t| {
                if t == OUTSIDE_AGENT { "true".into() } else { format!("{var}.name like {}", quote(&t.to_lowercase())) }
            })
            .collect();
    if parts.is_empty() { "false".into() } else { format!("({})", parts.join(" || ")) }
}

/// A permit's condition on its subject: `who` as ever for everyone else; for an outside agent, only terms that name it
/// (and none of `except`, matched as ever, since leaving out only narrows).
fn permit_subject(r: &Rule, groups: &BTreeMap<String, Vec<String>>) -> anyhow::Result<String> {
    let who = subject(r, groups)?;
    let mut named = names_outside_agent("principal", &r.who.items());
    if let Some(e) = &r.except {
        named = format!("({named} && !{})", any("principal", &e.items(), groups)?);
    }
    Ok(format!("((!principal.outside_agent && {who}) || (principal.outside_agent && {named}))"))
}

/// A permit's condition on its target: `to` as ever for everything else; an outside agent only when a term names it.
/// No `to` means anything, but never an outside agent: writing to one takes a rule that names it.
fn permit_target(to: Option<&OneOrMany>, groups: &BTreeMap<String, Vec<String>>) -> anyhow::Result<String> {
    let (all, named) = match to {
        Some(t) => (any("resource", &t.items(), groups)?, names_outside_agent("resource", &t.items())),
        None => ("true".into(), "false".into()),
    };
    Ok(format!("((!resource.outside_agent && {all}) || (resource.outside_agent && {named}))"))
}

/// The condition on the subject: matches `who` and none of `except`.
fn subject(r: &Rule, groups: &BTreeMap<String, Vec<String>>) -> anyhow::Result<String> {
    let who = any("principal", &r.who.items(), groups)?;
    Ok(match &r.except {
        Some(e) => format!("({who} && !{})", any("principal", &e.items(), groups)?),
        None => who,
    })
}

fn actions(can: &OneOrMany) -> anyhow::Result<String> {
    let verbs = can.items();
    for v in &verbs {
        anyhow::ensure!(VERBS.contains(&v.as_str()), "unknown verb {v} (verbs: {})", VERBS.join(", "));
    }
    let list: Vec<String> = verbs.iter().map(|v| format!("Action::{}", quote(v))).collect();
    Ok(format!("[{}]", list.join(", ")))
}

fn add(
    set: &mut PolicySet,
    notes: &mut HashMap<String, String>,
    id: String,
    note: Option<&str>,
    src: String,
) -> anyhow::Result<()> {
    let p = Policy::parse(Some(PolicyId::new(&id)), &src).map_err(|e| anyhow::anyhow!("{id}: {e}\n{src}"))?;
    set.add(p).map_err(|e| anyhow::anyhow!("{id}: {e}"))?;
    if let Some(n) = note {
        notes.insert(id, n.to_string());
    }
    Ok(())
}

/// A list in a forbid that says whom it binds (a deny's `who` and `to`, an only's `who`): matched as ever, and an
/// outside agent named in it binds without case too (sc-12800).
fn binding(var: &str, terms: &[String], groups: &BTreeMap<String, Vec<String>>) -> anyhow::Result<String> {
    Ok(format!("({} || ({var}.outside_agent && {}))", any(var, terms, groups)?, names_outside_agent(var, terms)))
}

/// A list in a forbid that exempts (a deny's `except`, an only's `to`): it exempts an outside agent only where it
/// names it, as a permit takes one in (sc-12800). `*@*` there never lets an outside agent out of a forbid.
fn exempting(var: &str, terms: &[String], groups: &BTreeMap<String, Vec<String>>) -> anyhow::Result<String> {
    Ok(format!(
        "((!{var}.outside_agent && {}) || ({var}.outside_agent && {}))",
        any(var, terms, groups)?,
        names_outside_agent(var, terms)
    ))
}

/// A `deny` rule's condition, and an `only` rule's, with outside agents read as above.
fn deny_cond(r: &Rule, groups: &BTreeMap<String, Vec<String>>) -> anyhow::Result<String> {
    let mut who = binding("principal", &r.who.items(), groups)?;
    if let Some(e) = &r.except {
        who = format!("({who} && !{})", exempting("principal", &e.items(), groups)?);
    }
    let to = match &r.to {
        Some(t) => binding("resource", &t.items(), groups)?,
        None => "true".into(),
    };
    Ok(format!("{who} && {to}{}", until_cond(r)?))
}

fn only_cond(r: &Rule, groups: &BTreeMap<String, Vec<String>>) -> anyhow::Result<String> {
    let mut who = binding("principal", &r.who.items(), groups)?;
    if let Some(e) = &r.except {
        who = format!("({who} && !{})", exempting("principal", &e.items(), groups)?);
    }
    let to = match &r.to {
        Some(t) => exempting("resource", &t.items(), groups)?,
        None => "true".into(),
    };
    // Outside the list, and not a reply to a session that wrote first.
    Ok(format!("{who} && !{to} && !context.reply{}", until_cond(r)?))
}

/// A forbid for single sessions (`src`), decided for a request to or from an outside agent by `cond`, the rule as
/// written: the single-session match compares names with their case, and an outside agent's address has none.
fn or_outside(src: &str, cond: &str) -> anyhow::Result<String> {
    let bad = || anyhow::anyhow!("unexpected rule source {src}");
    let (head, body) = src.split_once(" when { ").ok_or_else(bad)?;
    let body = body.strip_suffix(" };").ok_or_else(bad)?;
    Ok(format!(
        "{head} when {{ (!principal.outside_agent && !resource.outside_agent && ({body})) || \
         ((principal.outside_agent || resource.outside_agent) && {cond}) }};"
    ))
}

/// `deny` and `only` rules as `forbid` policies, into `set`, with ids prefixed by `prefix`. A rule for single sessions
/// is checked as one, except for a request to or from an outside agent, which is checked as written (sc-12800).
fn forbids(
    set: &mut PolicySet,
    notes: &mut HashMap<String, String>,
    prefix: &str,
    deny: &[Rule],
    only: &[Rule],
    groups: &BTreeMap<String, Vec<String>>,
    sessions: &fleetlayer_protocol::session_rules::Rules,
) -> anyhow::Result<()> {
    for (i, r) in deny.iter().enumerate() {
        let id = format!("{prefix}deny[{i}]");
        let cond = deny_cond(r, groups)?;
        let src = match crate::session_rules::at(sessions, &id) {
            Some(sr) => or_outside(&crate::session_rules::deny_src(sr), &cond)?,
            None => format!("forbid(principal, action in {}, resource) when {{ {cond} }};", actions(&r.can)?),
        };
        add(set, notes, id, r.why.as_deref(), src)?;
    }
    for (i, r) in only.iter().enumerate() {
        let id = format!("{prefix}only[{i}]");
        let cond = only_cond(r, groups)?;
        let src = match crate::session_rules::at(sessions, &id) {
            Some(sr) => or_outside(&crate::session_rules::only_src(sr), &cond)?,
            None => format!("forbid(principal, action in {}, resource) when {{ {cond} }};", actions(&r.can)?),
        };
        add(set, notes, id, r.why.as_deref(), src)?;
    }
    Ok(())
}

/// Which side of a request a name is on, for terms that mean something different on each (`*`, `owner`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Who,
    To,
}

impl Compiled {
    /// A target pattern in the policy that names some sessions of `node` and not others (`review@home`, `worker-*@*`, a
    /// group holding one), if any: a request that names its session by a sealed tab the plane can't read
    /// (a start, sc-9581) can't be checked against it, so it's refused. `*@<node>` and `*` name every session alike.
    pub fn names_sessions_on(&self, node: &str) -> Option<String> {
        self.naming(&["to"], vec![]).into_iter().map(|(p, _)| p).find(|p| names_some_sessions(p, Some(node), Side::To))
    }

    /// The patterns under `keys`, then `more` (pattern, where it's from), a group's members in a group's place, each
    /// with where it came from.
    fn naming(&self, keys: &[&str], more: Vec<(String, Option<String>)>) -> Vec<(String, Option<String>)> {
        let Ok(mut file) = serde_json::to_value(&self.file) else { return vec![] };
        // Rules for single sessions are split between the plane and the receiving node (`session_rules`), not held here.
        for at in self.sessions.places() {
            if let Some((kind, i)) = at.strip_suffix(']').and_then(|a| a.split_once('['))
                && let Some(r) = i.parse::<usize>().ok().and_then(|i| file.get_mut(kind)?.get_mut(i))
            {
                *r = serde_json::Value::Null;
            }
        }
        let mut patterns = vec![];
        collect_names(&file, keys, &mut patterns);
        let mut out = vec![];
        for (p, from) in patterns.into_iter().map(|p| (p, None)).chain(more) {
            match p.strip_prefix("group:").and_then(|g| self.file.groups.get(g).map(|m| (g, m))) {
                Some((g, members)) => {
                    let from = match from {
                        Some(f) => format!("group {g}, in {f}"),
                        None => format!("group {g}"),
                    };
                    out.extend(members.iter().map(|m| (m.clone(), Some(from.clone()))))
                }
                None => out.push((p, from)),
            }
        }
        out
    }

    /// Why session names can't be sealed (`sealed_names`, sc-9581) under this policy, if they can't: it names some
    /// agents' sessions and not others, on either side of a rule (`review@home`, `worker-*@*`, a group holding one, an
    /// untrusted tab). `children` is fine: it's decided by session ID. With names sealed the control plane never reads a tab, so it couldn't hold
    /// those rules: it says which they are and how to write them instead.
    pub fn blocks_sealing(&self) -> Option<String> {
        self.sealing_problem(None)
    }

    /// Why one node can't seal its sessions' names on its own (`names: {sealed: true}` in its node.yaml, sc-10086)
    /// under this policy, if it can't: a rule names some of that node's sessions and not others, on either side.
    pub fn blocks_sealing_on(&self, node: &str) -> Option<String> {
        self.sealing_problem(Some(node))
    }

    fn sealing_problem(&self, node: Option<&str>) -> Option<String> {
        let mut found: Vec<String> = vec![];
        let untrusted = self.file.untrusted.iter().map(|u| (u.clone(), Some("untrusted".to_string()))).collect();
        let targets = self.naming(&["to"], vec![]).into_iter().map(|n| (n, Side::To));
        // `except` and `asked_by` name subjects too: a session left out of a rule, or one that may ask for a role.
        let subjects = self.naming(&["who", "except", "asked_by"], untrusted).into_iter().map(|n| (n, Side::Who));
        for ((p, from), side) in targets.chain(subjects) {
            if !names_some_sessions(&p, node, side) {
                continue;
            }
            let shown = match from {
                Some(f) => format!("{p} (in {f})"),
                None => p,
            };
            if !found.contains(&shown) {
                found.push(shown);
            }
        }
        if found.is_empty() {
            return None;
        }
        let whose = match node {
            Some(n) => format!("{n}'s session names can't be sealed (names: sealed in its node.yaml)"),
            None => "session names can't be sealed (sealed_names)".to_string(),
        };
        Some(format!(
            "{whose} while the access policy names agents' sessions one by one, \
             because the control plane never reads a sealed tab and couldn't hold these rules: {}. Write each by node \
             instead: `*@home` for every session on home, `*@build-*` for every session on those nodes; agents that need \
             rules of their own get a node of their own (their own Unix user and node) and are named by it. `children` \
             can stay: it goes by session ID.",
            found.join(", ")
        ))
    }
    /// Whether any rule names `children` (so deciding needs to know who started the target), found once when it's
    /// compiled.
    pub fn uses_children(&self) -> bool {
        self.uses_children
    }

    /// Compile `file`, whose text parsed as it is was `raw`: the rules for single sessions are read from `raw`, the
    /// way the receiving node reads them from the signed text, so the plane and its nodes never read them differently.
    pub fn compile(file: PolicyFile, raw: &serde_json::Value) -> anyhow::Result<Compiled> {
        anyhow::ensure!(file.version == 2, "this is a version {} policy; version 2 is expected", file.version);
        let default_allow = match file.default.as_str() {
            "allow" => true,
            "deny" => false,
            d => anyhow::bail!("default is allow or deny (got {d})"),
        };
        let people_default = file.default_people.as_deref().unwrap_or("own");
        anyhow::ensure!(
            matches!(people_default, "own" | "deny" | "allow"),
            "default_people is own, deny or allow (got {people_default})"
        );
        if let Some(e) = &file.agents_elsewhere {
            anyhow::ensure!(matches!(e.as_str(), "allow" | "deny"), "agents_elsewhere is allow or deny (got {e})");
        }
        for (name, members) in &file.groups {
            for m in members {
                anyhow::ensure!(!m.starts_with("group:"), "group {name}: groups can't contain groups");
                let ok = valid_pattern(m)
                    || m.strip_prefix("team:").is_some_and(valid_slug)
                    || matches!(m.as_str(), "role:admin" | "role:member");
                anyhow::ensure!(ok, "group {name}: {m:?} isn't a pattern, team:<name> or role:<role>");
            }
        }
        for name in file.owner_paths.iter().flatten() {
            anyhow::ensure!(
                !name.is_empty() && !name.contains(['/', '*', ':', '@']),
                "owner_paths: {name:?} isn't a service's name (the <name> of service:<name>/…)"
            );
        }
        for (pattern, owner) in &file.owners {
            anyhow::ensure!(valid_pattern(pattern) && pattern != "*", "owners: {pattern:?} isn't a pattern");
            // An agent names its own tab, so ownership of what's on a node goes by the node alone: `*@<node>` (its
            // sessions, shell and plugins) or `-@<node>`, never a tab (`ci@*` would let any session called ci claim
            // the owner). Tools, commands and bundles are their node's too.
            if crate::directory::is_agent_side(pattern) {
                let (before, _) = pattern.rsplit_once('@').unwrap_or_default();
                anyhow::ensure!(
                    before == "*" || before == "-",
                    "owners: {pattern:?} names agents by their tab, which they choose: own a node's things with \
                     \"*@<node>\""
                );
            }
            anyhow::ensure!(
                valid_owner(owner),
                "owners: {pattern}'s owner {owner:?} isn't person:<handle> or team:<name>"
            );
        }
        for (key, list) in [("act_for_people", &file.act_for_people), ("mailers", &file.mailers)] {
            for s in list {
                anyhow::ensure!(
                    one_plugin(s).is_some(),
                    "{key}: {s:?} isn't plugin:<name>@<node> (one plugin on one node, no patterns)"
                );
            }
        }
        let mut patterns: Vec<(&str, &str)> = vec![];
        for p in &file.provisioners {
            anyhow::ensure!(crate::link::valid_command_name(&p.node), "provisioners: {:?} isn't a node's name", p.node);
            anyhow::ensure!(
                crate::link::valid_command_name(p.tool()),
                "provisioners: {}'s tool {:?} isn't a tool's name",
                p.node,
                p.tool()
            );
            anyhow::ensure!(!p.profiles.is_empty(), "provisioners: {} names no profiles", p.node);
            anyhow::ensure!(p.max > 0, "provisioners: {}'s max is at least 1", p.node);
            for (name, prof) in &p.profiles {
                anyhow::ensure!(valid_slug(name), "provisioners: {}: {name:?} isn't a profile's name", p.node);
                anyhow::ensure!(
                    valid_slug(&prof.team),
                    "provisioners: {}/{name}: {:?} isn't a team's name",
                    p.node,
                    prof.team
                );
                let prefix = prof.names.strip_suffix('*').unwrap_or_default();
                anyhow::ensure!(
                    prefix.len() >= 2
                        && crate::link::valid_command_name(prefix.trim_end_matches('-'))
                        && !prefix.contains('*'),
                    "provisioners: {}/{name}: names is a prefix of two characters or more and *, like build-* (got {:?})",
                    p.node,
                    prof.names
                );
                for (other, by) in &patterns {
                    anyhow::ensure!(
                        !(prefix.starts_with(other) || other.starts_with(prefix)),
                        "provisioners: {}/{name}'s names {:?} overlap {by}'s",
                        p.node,
                        prof.names
                    );
                }
                patterns.push((prefix, &p.node));
            }
        }
        let g = &file.groups;
        let mut enforced = PolicySet::new();
        let mut notes = HashMap::new();
        let sessions = fleetlayer_protocol::session_rules::extract(raw).map_err(|e| anyhow::anyhow!("{e}"))?;
        forbids(&mut enforced, &mut notes, "", &file.deny, &file.only, g, &sessions)?;
        // A session that reads untrusted input never makes, resumes, wakes, pauses, extends or destroys a machine
        // (sc-9206): a crafted email mustn't be able to rent a box, take one away from the agent using it, or keep one
        // running past its lifetime.
        // An outside agent counts as reading untrusted input, whatever the policy says (sc-12800).
        if !file.provisioners.is_empty() {
            let who = format!("({} || principal.outside_agent)", any("principal", &file.untrusted, g)?);
            let mut to = vec![];
            for p in &file.provisioners {
                for m in ["create", "resume", "wake", "pause", "pause-force", "extend", "destroy"] {
                    to.push(format!("resource.name like {}", quote(&format!("tool:{}/{m}/*@{}", p.tool(), p.node))));
                }
            }
            let src = format!(
                "forbid(principal, action in [Action::\"call\"], resource) when {{ ({who}) && ({}) }};",
                to.join(" || ")
            );
            add(
                &mut enforced,
                &mut notes,
                "deny[machines]".into(),
                Some("sessions that read untrusted input can't make, resume, pause, extend or destroy machines"),
                src,
            )?;
        }
        // A session that reads untrusted input never puts a secret on a node (sc-10117): a crafted email mustn't be able
        // to plant a value in another role's environment. Nor does it spend the person's money (sc-12809). An outside
        // agent always counts as one (sc-12800).
        {
            let who = format!("({} || principal.outside_agent)", any("principal", &file.untrusted, g)?);
            add(
                &mut enforced,
                &mut notes,
                "deny[put_secret]".into(),
                Some("sessions that read untrusted input can't put secrets on nodes"),
                format!("forbid(principal, action in [Action::\"put_secret\"], resource) when {{ {who} }};"),
            )?;
            add(
                &mut enforced,
                &mut notes,
                "deny[spend]".into(),
                Some("sessions that read untrusted input can't let a session spend extra usage"),
                format!("forbid(principal, action in [Action::\"spend\"], resource) when {{ {who} }};"),
            )?;
        }
        for (i, r) in file.allow.iter().enumerate() {
            if let Some(sr) = crate::session_rules::at(&sessions, &format!("allow[{i}]")) {
                // A request to or from an outside agent (sc-12800) is decided by the rule as written, as other rules
                // are, with outside agents only where it names them; every other request by the rule for single
                // sessions.
                let body = crate::session_rules::allow_src(sr);
                let cond = body
                    .split_once(" when { ")
                    .and_then(|(_, c)| c.strip_suffix(" };"))
                    .ok_or_else(|| anyhow::anyhow!("allow[{i}]: unexpected rule source {body}"))?;
                let outside =
                    format!("{} && {}{}", permit_subject(r, g)?, permit_target(r.to.as_ref(), g)?, until_cond(r)?);
                let src = format!(
                    "permit(principal, action in [Action::\"message\"], resource) when {{ (!principal.outside_agent && \
                     !resource.outside_agent && {cond}) || ((principal.outside_agent || resource.outside_agent) && \
                     {outside}) }};"
                );
                add(&mut enforced, &mut notes, format!("allow[{i}]"), r.why.as_deref(), src)?;
                continue;
            }
            let who = permit_subject(r, g)?;
            let to = permit_target(r.to.as_ref(), g)?;
            // An unconfirmed rule leaves out sensitive tools given to someone else's agents (sc-9039).
            let tools = r.can.items().iter().any(|c| c == "use_tool" || c == "call");
            let sensitive = if tools && !r.confirm_sensitive { " && !context.sensitive" } else { "" };
            let src = format!(
                "permit(principal, action in {}, resource) when {{ {who} && {to}{}{sensitive} }};",
                actions(&r.can)?,
                until_cond(r)?
            );
            add(&mut enforced, &mut notes, format!("allow[{i}]"), r.why.as_deref(), src)?;
        }
        if default_allow {
            add(
                &mut enforced,
                &mut notes,
                "default".into(),
                Some("the default is allow, within what the agent's owner reaches"),
                // A sensitive tool given to someone else's agent is left out (sc-9039; a plane of one person keeps it).
                "permit(principal, action, resource) when { !principal.person && !principal.outside_agent && \
                 !resource.outside_agent && context.reach && !context.default_leaves_out };"
                    .into(),
            )?;
            add(
                &mut enforced,
                &mut notes,
                "default_team_message".into(),
                Some("a team's agents may message its members' sessions"),
                "permit(principal, action == Action::\"message\", resource) when { !principal.person && \
                 !principal.outside_agent && !resource.outside_agent && context.member_of_team };"
                    .into(),
            )?;
        }
        // An answer to a message an outside agent sent this session, named by its ID (sc-12802): whatever the default.
        // Forbids, only lists and limits still apply; writing to it first takes a rule that names it.
        add(
            &mut enforced,
            &mut notes,
            "default_outside_reply".into(),
            Some("a session may answer a message an outside agent sent it, by the message's ID, within a day"),
            "permit(principal, action == Action::\"message\", resource) when { !principal.person && \
             !principal.outside_agent && resource.outside_agent && context.outside_reply };"
                .into(),
        )?;
        match people_default {
            "own" => add(
                &mut enforced,
                &mut notes,
                "default_people".into(),
                Some(
                    "people may do anything to what they own, and read, chat in, start sessions on and put secrets on \
                     what their teams own",
                ),
                // A team's machine is for its members to work on together: they read its sessions, chat in them and
                // start new ones (a shared project), never close or take them over unless a rule says.
                "permit(principal, action, resource) when { principal.person && !principal.automation && \
                 (context.same_owner || (action in [Action::\"read\", Action::\"put_secret\", Action::\"attach\", \
                 Action::\"start\"] && context.team_owns)) };"
                    .into(),
            )
            .and_then(|_| {
                // A tenant's admins sign in to and administer its services (never someone's data under one).
                add(
                    &mut enforced,
                    &mut notes,
                    "default_admins".into(),
                    Some("the built-in default for admins: a tenant's admins sign in to and administer its services"),
                    "permit(principal, action in [Action::\"sign_in\", Action::\"admin\"], resource) when { \
                     principal.person && principal in Role::\"admin\" && resource.name like \"service:*\" && \
                     !(resource.name like \"service:*/*\") };"
                        .into(),
                )
            })
            .and_then(|_| {
                // Everyone signs in to Fleetlayer's phone app (the sign-in service's client `mobile`): its device acts
                // as that person only, so it opens nothing they couldn't reach already, and nobody invited is left at
                // "No access" after making a passkey. A deny rule, or default_people: deny, takes it away.
                add(
                    &mut enforced,
                    &mut notes,
                    "default_phone_app".into(),
                    Some("the built-in default for people: everyone signs in to the Fleetlayer phone app"),
                    format!(
                        "permit(principal, action == Action::\"sign_in\", resource) when {{ principal.person && \
                         !principal.automation && resource.name == \"{PHONE_APP}\" }};"
                    ),
                )
            })?,
            "allow" => add(
                &mut enforced,
                &mut notes,
                "default_people".into(),
                Some("the default for people is allow"),
                "permit(principal, action, resource) when { principal.person && !principal.automation };".into(),
            )?,
            _ => {}
        }
        for t in &file.untrusted {
            term("principal", t, g)?;
        }
        for r in &file.justify {
            any("principal", &r.who.items(), g)?;
            actions(&r.can)?;
            until_cond(r)?;
        }
        for (name, role) in &file.roles {
            anyhow::ensure!(valid_slug(name), "roles: {name:?} isn't a role's name (a lowercase slug)");
            let who = role.who.items();
            anyhow::ensure!(!who.is_empty(), "roles: {name} names no agents (who)");
            for w in &who {
                anyhow::ensure!(
                    w.contains('@') && !w.starts_with("person:") && valid_pattern(w),
                    "roles: {name}: {w:?} isn't an agent pattern (`*@<node>`): a role is the agents of a node"
                );
            }
            match role.activation.as_deref() {
                None | Some("always") | Some("window") => {}
                Some(a) => anyhow::bail!("roles: {name}: activation is always or window (got {a})"),
            }
            if let Some(l) = &role.longest {
                let ms = parse_duration_ms(l)?;
                anyhow::ensure!(ms > 0, "roles: {name}: longest must be more than nothing");
            }
            if let Some(a) = &role.asked_by {
                any("principal", &a.items(), g)?;
            }
        }
        for r in file.ask.iter().flatten() {
            parse_duration_ms(&r.hold)?;
            if let Some(a) = &r.approvers {
                anyhow::ensure!(
                    matches!(a.as_str(), "owner" | "admins")
                        || a.strip_prefix("team:").is_some_and(valid_slug)
                        || a.strip_prefix("person:").is_some_and(valid_slug),
                    "ask: approvers {a:?} isn't owner, admins, team:<name> or person:<handle>"
                );
            }
            any("principal", &r.who.items(), g)?;
            actions(&r.can)?;
        }
        for l in &file.limits {
            any("principal", &l.who.items(), g)?;
        }
        // Audit rules: decided against everything allowed, so a forbid there means "would have refused".
        let mut audit = PolicySet::new();
        forbids(&mut audit, &mut notes, "audit.", &file.audit.deny, &file.audit.only, g, &Default::default())?;
        add(&mut audit, &mut notes, "audit.base".into(), None, "permit(principal, action, resource);".into())?;
        let uses_children = serde_json::to_value(&file).is_ok_and(|v| mentions(&v, "children"));
        Ok(Compiled { file, enforced, audit, notes, uses_children, sessions })
    }

    /// Rules that do what they say but probably not what was meant, for `acl apply` to print.
    pub fn warnings(&self) -> Vec<String> {
        let mut out = vec![];
        for (i, r) in self.file.ask.iter().flatten().enumerate() {
            let covers_run = r.can.items().iter().any(|c| c == "run");
            if covers_run && parse_duration_ms(&r.hold).is_ok_and(|h| h != ONCE) {
                out.push(format!(
                    "ask[{i}] approves shared commands (run) for {}: one approval allows every run of that command for \
                     that long, whatever its arguments, though the person saw only the first. Use `for: once` for \
                     commands that deploy, change or delete things",
                    r.hold
                ));
            }
            let covers_call = r.can.items().iter().any(|c| c == "call" || c == "*");
            if covers_call && parse_duration_ms(&r.hold).is_ok_and(|h| h != ONCE) {
                out.push(format!(
                    "ask[{i}] approves tool calls (call) for {}: one approval allows every call to its target for that \
                     long, whatever the arguments, though the person saw only the first. Use `for: once` for calls \
                     that send, change or delete things, and for programs (Executor's execute)",
                    r.hold
                ));
            }
        }
        // An Executor path without its `tools.` prefix (sc-11935): the gate checks every path as `tools.<app>.<tool>`
        // (`target_prefix:`, sc-10696), so a rule naming the bare spelling never matches. Keyed on the tool being
        // named executor, since the prefix lives in the gate node's config.
        let rules = [("deny", &self.file.deny), ("only", &self.file.only), ("allow", &self.file.allow)];
        let targets = rules
            .iter()
            .flat_map(|(kind, rules)| rules.iter().enumerate().map(move |(i, r)| (format!("{kind}[{i}]"), &r.to)))
            .chain(self.file.ask.iter().flatten().enumerate().map(|(i, r)| (format!("ask[{i}]"), &r.to)));
        for (rule, to) in targets {
            for t in to.as_ref().map(|t| t.items()).unwrap_or_default() {
                if let Some(path) = bare_executor_path(&t) {
                    out.push(format!(
                        "{rule} names the Executor path {path:?} without its tools. prefix: a gate with \
                         `target_prefix: {{call: \"tools.\"}}` checks every path as tools.{path}, so this never matches. \
                         Write tool:executor/call/tools.{path}@…"
                    ));
                }
            }
        }
        out
    }

    pub fn parse(text: &str) -> anyhow::Result<Compiled> {
        let file: PolicyFile = yaml_serde::from_str(text)?;
        let raw: serde_json::Value = yaml_serde::from_str(text)?;
        Compiled::compile(file, &raw)
    }

    /// The member `name` is, when it's a person in the scope's tenant.
    fn person<'a>(scope: Option<Scope<'a>>, name: &str) -> Option<(&'a str, &'a crate::directory::Person)> {
        let h = name.strip_prefix("person:")?;
        let (handle, p) = scope?.tenant.people.get_key_value(h)?;
        Some((handle.as_str(), p))
    }

    /// The teams a person is in (with the teams above them); empty for agents.
    fn teams(scope: Option<Scope>, name: &str) -> std::collections::BTreeSet<String> {
        match (scope, name.strip_prefix("person:")) {
            (Some(s), Some(h)) => s.tenant.teams_of(h),
            _ => Default::default(),
        }
    }

    /// Whether a group member (a pattern, `team:…` or `role:…`) takes in `name`.
    fn group_member(scope: Option<Scope>, m: &str, name: &str) -> bool {
        if let Some(team) = m.strip_prefix("team:") {
            return Compiled::teams(scope, name).contains(team);
        }
        if let Some(role) = m.strip_prefix("role:") {
            return Compiled::person(scope, name).is_some_and(|(_, p)| p.role == role);
        }
        subject_glob(m, name)
    }

    /// The names of the policy's groups `name` belongs to.
    fn group_names(&self, scope: Option<Scope>, name: &str) -> HashSet<String> {
        self.file
            .groups
            .iter()
            .filter(|(_, members)| members.iter().any(|m| Compiled::group_member(scope, m, name)))
            .map(|(g, _)| g.clone())
            .collect()
    }

    /// Whether `target` is of a kind whose name says its owner: a pages or app space, or a service path whose service
    /// names owners (`owner_paths:`). One of those that names nobody is someone's all the same (sc-10302).
    fn names_owners(&self, target: &str) -> bool {
        target.starts_with("page:")
            || target.starts_with("app:")
            || target
                .strip_prefix("service:")
                .and_then(|r| r.split_once('/'))
                .is_some_and(|(service, _)| self.owner_in_path(service))
    }

    /// Whether `service`'s targets name their owner first (`owner_paths:`).
    fn owner_in_path(&self, service: &str) -> bool {
        match &self.file.owner_paths {
            Some(list) => list.iter().any(|s| s == service),
            None => DEFAULT_OWNER_PATHS.contains(&service),
        }
    }

    /// The mail plugins the policy names, as (node, plugin), in order.
    pub fn mailers(&self) -> Vec<(&str, &str)> {
        self.file.mailers.iter().filter_map(|s| one_plugin(s)).map(|(name, node)| (node, name)).collect()
    }

    /// Whether the policy names `subject` (`plugin:<name>@<node>`) in `act_for_people`.
    pub fn acts_for_people(&self, subject: &str) -> bool {
        self.file.act_for_people.iter().any(|s| s == subject)
    }

    /// The provisioner entry for `node`, when the policy names it.
    pub fn provisioner(&self, node: &str) -> Option<&Provisioner> {
        self.file.provisioners.iter().find(|p| p.node == node)
    }

    /// The provisioner and profile whose names a node called `name` falls under: only that provisioner may make it.
    pub fn reserved_by(&self, name: &str) -> Option<(&Provisioner, &str)> {
        self.file.provisioners.iter().find_map(|p| {
            p.profiles
                .iter()
                .find(|(_, prof)| prof.names.strip_suffix('*').is_some_and(|pre| name.starts_with(pre)))
                .map(|(profile, _)| (p, profile.as_str()))
        })
    }

    /// The machine the node of `name` is, if a provisioner the policy still names made it.
    fn machine_of<'s>(&self, scope: Option<Scope<'s>>, name: &str) -> Option<&'s crate::directory::Machine> {
        let s = scope?;
        let node = crate::directory::node_of(name)?;
        s.fleet.machine(&s.tenant.id, node).filter(|m| self.provisioner(&m.provisioner).is_some())
    }

    /// Whether `who` owns the machine `target` (a call on a provisioner's tool naming one of its machines) names: the
    /// caller that asked for it, another agent of the same person as that caller, or a person in the owning team (or
    /// an agent of one). Decided from what the plane recorded, never from tab names (sc-9206). A machine's node is
    /// owned by its team, but that makes nobody on it an owner: an agent on one of the team's machines owns only the
    /// machines it asked for, so it can't extend its own machine or pause and destroy its neighbours unasked.
    pub fn machine_owner(&self, scope: Option<Scope>, who: &str, target: &str) -> bool {
        let Some(s) = scope else { return false };
        let Some((tool, _, machine, prov)) = machine_target(target) else { return false };
        if self.provisioner(prov).is_none_or(|p| p.tool() != tool) {
            return false;
        }
        let Some(m) = s.fleet.machine(&s.tenant.id, machine) else { return false };
        if m.provisioner != prov {
            return false;
        }
        if m.requested_by.as_deref() == Some(who) {
            return true;
        }
        if self.machine_of(scope, who).is_some() {
            return false;
        }
        let who_owner = self.owner_of(scope, who);
        let Some(handle) = who_owner.strip_prefix("person:") else { return false };
        m.requested_by.as_deref().is_some_and(|r| self.owner_of(scope, r) == who_owner)
            || s.tenant.teams_of(handle).contains(&m.team)
    }

    /// Who owns `name`, in the scope's tenant: `person:<handle>`, `team:<name>`, `tenant` (a tenant's own node), or ""
    /// when nobody does. `owners:` first (the most specific pattern), then a person themselves, then the path of a
    /// service that names owners there (`service:<name>/<owner>/…`, `owner_paths:`), then a page or app space named
    /// after one of the tenant's people (`page:<handle>/…`), then a webhook endpoint's owner node's owner, then a node's
    /// owner for what's on it.
    pub fn owner_of(&self, scope: Option<Scope>, name: &str) -> String {
        // An outside agent's owner is the one its record names, never an `owners:` pattern's (sc-12800).
        if let Some(a) = scope.and_then(|s| s.tenant.outside_agent(name)) {
            return a.owner.clone();
        }
        let mut candidates = vec![name.to_string()];
        if crate::directory::is_agent_side(name)
            && let Some((_, node)) = name.rsplit_once('@')
        {
            candidates.push(format!("-@{node}"));
        }
        for c in &candidates {
            if let Some((_, owner)) =
                self.file.owners.iter().filter(|(p, _)| crate::acl::glob(p, c)).max_by_key(|(p, _)| p.len())
            {
                return owner.clone();
            }
        }
        if name.starts_with("person:") {
            return name.to_string();
        }
        if let Some(rest) = name.strip_prefix("service:") {
            // Only a service that says its paths name owners: `service:leases/<kind>/…` and `service:workload/<name>`
            // name no one, even when a person's handle is spelled the same.
            let Some((service, after)) = rest.split_once('/') else { return String::new() };
            if !self.owner_in_path(service) {
                return String::new();
            }
            let seg = after.split('/').next().unwrap_or_default();
            return match seg.strip_prefix("team:") {
                Some(t) if valid_slug(t) => format!("team:{t}"),
                None if valid_slug(seg) => format!("person:{seg}"),
                _ => String::new(),
            };
        }
        if let Some(rest) = name.strip_prefix("page:").or_else(|| name.strip_prefix("app:")) {
            // A space named after one of the tenant's people is theirs; any other space is the `owners:` patterns' to
            // say (pages space names can't hold `team:`).
            let space = rest.split('/').next().unwrap_or_default();
            return match scope {
                Some(s) if s.tenant.people.contains_key(space) => format!("person:{space}"),
                _ => String::new(),
            };
        }
        // A webhook endpoint is its owner node's owner's (sc-10308).
        if let Some(label) = name.strip_prefix("endpoint:") {
            return scope.map(|s| s.tenant.endpoint_owner(s.fleet, label)).unwrap_or_default();
        }
        scope.map(|s| s.tenant.node_owner(s.fleet, name)).unwrap_or_default()
    }

    /// Whether an agent whose node `who_owner` owns stays within what that owner reaches when it does `verb` to
    /// `target` (owned by `target_owner`), for the built-in default (sc-9040): on a plane with several people, one
    /// person's agents never see or touch another's sessions, tools or data unless a rule or a share opens them.
    ///
    /// - An agent on a node owned by a person who isn't a member here: nothing.
    /// - An agent of the tenant's own node (the services everyone uses: sign-in, pages, the AI auth hub, a secrets
    ///   source), and a service of the tenant sending as itself: everything, as the tenant's infrastructure. Shared
    ///   agent sessions go on a team's node instead.
    /// - Its owner's own things: always. Things nobody owns: always while one person signs in; once there are more, a
    ///   channel, what's on a machine, a webhook endpoint no node owns, and a page or app space or a service path that
    ///   names nobody, only for an admin's agent or one on a machine nobody owns (sc-10253, sc-10255, sc-10302,
    ///   sc-10305, sc-10308; channels filtered per subscriber stay open).
    /// - The tenant's own things, for anyone else: only [`TENANT_SHARED_VERBS`] once the tenant has more than one
    ///   person who signs in (everything before that).
    /// - A message to a person: always (it's how people are told things; whether they may read what it points at is
    ///   decided apart).
    /// - Things a team owns: `read`, `message` and subscribing to its channels, when the agent's owner is that team's
    ///   member (or the tenant).
    /// - An agent of a node nobody owns: everything while the tenant has at most one person who signs in (one person's
    ///   plane, or a fleet before anyone signed up); otherwise the first two, and nobody's things as an admin's
    ///   agent would (only an admin enrols such a node).
    /// - Without a tenant (a decision outside one, `acl` offline): always, as before.
    pub fn agent_reach(
        scope: Option<Scope>,
        (who, verb, target): (&str, &str, &str),
        who_owner: &str,
        target_owner: &str,
        names_owners: bool,
    ) -> bool {
        let Some(s) = scope else { return true };
        // Its node's owner doesn't belong here (a person outside the tenant, another tenant or its team), or it's
        // another tenant's node: not nobody's, someone else's, and that reaches nothing here.
        if s.tenant.foreign(s.fleet, who) {
            return false;
        }
        // A service sending as itself counts as the tenant's own, like the tenant's nodes, only when it's this
        // tenant's (its send token's tenant); any other service reaches nothing here.
        let service = crate::directory::is_service_sender(who);
        if service && !s.member(who) {
            return false;
        }
        let one_person = Compiled::one_person(s);
        if who_owner == "tenant" || service || (!who_owner.is_empty() && who_owner == target_owner) {
            return true;
        }
        let channel = verb == "subscribe" && target.starts_with("channel:");
        // Nobody's (sc-10253, sc-10255): every agent's while one person signs in. Once there are more, a channel
        // nobody owns, and what's on a machine nobody owns, are for the admins' agents and the agents on machines
        // nobody owns (only an admin enrols one; sc-10305: their subscriptions mustn't stop when a second person
        // joins). Channels filtered per subscriber stay open. Nobody's things that aren't on a machine, aren't
        // channels and don't name an owner (leases, workloads, hosts) stay everyone's.
        if target_owner.is_empty() {
            let admins = one_person || who_owner.is_empty() || Compiled::admin(s, who_owner);
            // A page or app space, or a service path, of a kind that names its owner but names nobody here (a space
            // called `personal`, say) is someone's, unsaid: never open to everyone (sc-10302). An endpoint no node
            // owns is like what's on a machine nobody owns (sc-10308): its settings and parser show what a sender
            // delivers. A workload token (sc-10307) opens what an outside service keeps (OpenBao's secrets): the
            // admins' machines' alone; a member's or a team's needs a rule naming the audience.
            let open = if channel {
                FILTERED_CHANNELS.contains(&target)
            } else {
                !names_owners
                    && crate::directory::node_of(target).is_none()
                    && !target.starts_with("endpoint:")
                    && !target.starts_with("service:workload/")
            };
            return admins || open;
        }
        if target_owner == "tenant" {
            return one_person || TENANT_SHARED_VERBS.contains(&verb);
        }
        if verb == "message" && target.starts_with("person:") {
            return true;
        }
        if who_owner.is_empty() {
            return one_person;
        }
        if let Some(team) = target_owner.strip_prefix("team:")
            && (matches!(verb, "read" | "message") || channel)
        {
            return who_owner.strip_prefix("person:").is_some_and(|h| s.tenant.teams_of(h).contains(team));
        }
        false
    }

    /// Whether the scope's tenant has at most one person who signs in (people added with `person add` don't count).
    /// Whether `who` decides on a plane of one person who signs in, and isn't another tenant's: sc-9039's sensitive
    /// tools change nothing for it (no confirmed rules needed, the default unchanged).
    pub fn one_person_exempt(s: Scope, who: &str) -> bool {
        Compiled::one_person(s) && !s.tenant.foreign(s.fleet, who)
    }

    /// Whether `owner` (`person:<handle>`) is one of the tenant's admins.
    pub fn admin(s: Scope, owner: &str) -> bool {
        owner.strip_prefix("person:").and_then(|h| s.tenant.people.get(h)).is_some_and(|p| p.role == "admin")
    }

    pub fn one_person(s: Scope) -> bool {
        s.tenant.people.values().filter(|p| p.role != crate::people::AUTOMATION).count() <= 1
    }

    /// Whether a message from `who` to the session `target` is delivered as outside data because the session is on a
    /// node the tenant owns and `who` isn't the tenant's own (its node, or its service): text typed into a session that
    /// reaches everything (sc-9040 review). Only once the tenant has more than one person; never for plugins, tools or
    /// a node's shell, and never without a scope.
    pub fn outside_to_tenant(&self, scope: Option<Scope>, who: &str, target: &str) -> bool {
        let Some(s) = scope else { return false };
        let Some((name, _)) = target.rsplit_once('@') else { return false };
        if name.is_empty() || name == "-" || name.contains(':') || Compiled::one_person(s) {
            return false;
        }
        let own = self.owner_of(scope, who) == "tenant" || (crate::directory::is_service_sender(who) && s.member(who));
        !own && self.owner_of(scope, target) == "tenant"
    }

    /// The `owners:` pattern that gives the space a person with `handle` would own by its name (`page:<handle>/…`,
    /// `app:<handle>/…`) to someone else, with that owner: such a handle collides with a shared space, so invites and
    /// new people refuse it (`owners:` still wins over the name wherever it reaches).
    pub fn space_claimed(&self, handle: &str) -> Option<(String, String)> {
        let me = format!("person:{handle}");
        // A pattern that names the space (`page:<handle>/*`, or one page of it, when the rest would read as the
        // person's); a catch-all (`page:*`) names no space and leaves every handle free.
        let over = |p: &str| ["page", "app"].iter().any(|k| p.starts_with(&format!("{k}:{handle}/")));
        self.file
            .owners
            .iter()
            .filter(|(p, o)| over(p) && **o != me)
            .max_by_key(|(p, _)| p.len())
            .map(|(p, o)| (p.clone(), o.clone()))
    }

    /// Whether a message from `who` into the session `target` arrives as outside data because `who` is on a team's
    /// machine and `target` on a person's own (sc-10256): everyone in the team can steer the team's agent, so its words
    /// in her private session would be anyone's words passing as trusted ones, and her session's reply could go back to
    /// the shared transcript. Only once the tenant has more than one person; never without a scope.
    pub fn team_to_person(&self, scope: Option<Scope>, who: &str, target: &str) -> bool {
        let Some(s) = scope else { return false };
        let Some((name, _)) = target.rsplit_once('@') else { return false };
        if name.is_empty() || name == "-" || name.contains(':') || Compiled::one_person(s) {
            return false;
        }
        self.owner_of(scope, who).starts_with("team:") && self.owner_of(scope, target).starts_with("person:")
    }

    /// Whether an agent of a team's node is reaching something a member of that team owns: the built-in
    /// `default_team_message` lets it message them (a 'ci' session telling whoever pushed), never more.
    pub fn team_agent_to_member(scope: Option<Scope>, who_owner: &str, target_owner: &str) -> bool {
        let (Some(s), Some(handle), Some(team)) =
            (scope, target_owner.strip_prefix("person:"), who_owner.strip_prefix("team:"))
        else {
            return false;
        };
        s.tenant.teams_of(handle).contains(team)
    }

    /// Whether `name` isn't a member of the scope's tenant (`outside`). Never true without a scope.
    fn outside(scope: Option<Scope>, name: &str) -> bool {
        // Who can be outside: agents, people, and a service sending as itself (`service:<name>`, not someone's data
        // in a service, `service:<name>/<owner>/…`).
        let principal = crate::directory::is_agent_side(name)
            || name.starts_with("person:")
            || (name.starts_with("service:") && !name.contains('/'));
        principal && scope.is_some_and(|s| !s.member(name))
    }

    /// Whether `name`, on `side`, matches one term; `other` is the request's other side (for `owner`).
    fn term_matches(&self, scope: Option<Scope>, t: &str, name: &str, side: Side, other: &str) -> bool {
        if let Some(g) = t.strip_prefix("group:") {
            return self.group_names(scope, name).contains(g);
        }
        if let Some(o) = t.strip_prefix("owned-by:") {
            return self.owner_of(scope, name) == o;
        }
        if t.starts_with("team:") || t.starts_with("role:") {
            return Compiled::group_member(scope, t, name);
        }
        if let Some(m) = t.strip_prefix("machine:") {
            let (prov, profile) = m.split_once('/').unwrap_or((m, "*"));
            return self
                .machine_of(scope, name)
                .is_some_and(|x| x.provisioner == prov && (profile == "*" || x.profile == profile));
        }
        match t {
            "machine-owner" => match side {
                Side::Who => self.machine_owner(scope, name, other),
                Side::To => self.machine_owner(scope, other, name),
            },
            "outside" => Compiled::outside(scope, name),
            "owner" => {
                let mine = self.owner_of(scope, other);
                side == Side::To && !mine.is_empty() && mine == self.owner_of(scope, name)
            }
            "children" => side == Side::To && !other.is_empty() && scope.is_some_and(|s| s.child),
            ANOTHER_MACHINE => side == Side::To && on_another_node(other, name),
            "*" if side == Side::To => true,
            _ => subject_glob(t, name),
        }
    }

    fn any_matches(&self, scope: Option<Scope>, terms: &[String], name: &str, side: Side, other: &str) -> bool {
        terms.iter().any(|t| self.term_matches(scope, t, name, side, other))
    }

    /// Whether `who` doing `verb` to `target` is covered by a rule's who, except, can and to.
    fn covers(
        &self,
        scope: Option<Scope>,
        (who_terms, except, can, to): (&OneOrMany, &Option<OneOrMany>, &OneOrMany, &Option<OneOrMany>),
        (who, verb, target): (&str, &str, &str),
    ) -> bool {
        can.items().iter().any(|c| c == verb)
            && self.any_matches(scope, &who_terms.items(), who, Side::Who, target)
            && !except.as_ref().is_some_and(|e| self.any_matches(scope, &e.items(), who, Side::Who, target))
            && to.as_ref().is_none_or(|t| self.any_matches(scope, &t.items(), target, Side::To, who))
    }

    /// Whether `who` belongs to any of `terms` (patterns, groups, teams, roles).
    pub fn matches(&self, terms: &[String], who: &str) -> bool {
        self.any_matches(None, terms, who, Side::Who, "")
    }

    /// How long an approval holds when `who` doing `verb` to `target` needs one; None when it doesn't.
    pub fn ask_for(&self, who: &str, verb: &str, target: &str) -> Option<i64> {
        self.ask_for_in(None, who, verb, target)
    }

    pub fn ask_for_in(&self, scope: Option<Scope>, who: &str, verb: &str, target: &str) -> Option<i64> {
        let defaults;
        let rules = match &self.file.ask {
            Some(r) => r,
            None => {
                defaults = [default_ask(), default_machine_asks(&self.file.provisioners)].concat();
                &defaults
            }
        };
        rules
            .iter()
            .filter(|r| self.covers(scope, (&r.who, &r.except, &r.can, &r.to), (who, verb, target)))
            .filter_map(|r| parse_duration_ms(&r.hold).ok())
            .min()
            // Spending is asked of the person whenever no rule of theirs covers this very caller and target: a rule
            // about other agents or other verbs never drops it (sc-12809).
            .or((verb == "spend").then_some(ONCE))
    }

    /// Whether the `ask:` rule that asks about `who` messaging `target` asks once per pair of nodes: one naming
    /// [`ANOTHER_MACHINE`] in its `to` (sc-11020). Its approval is then keyed by the two nodes, not the two sessions.
    pub fn asks_per_pair(&self, scope: Option<Scope>, who: &str, verb: &str, target: &str) -> bool {
        let defaults;
        let rules = match &self.file.ask {
            Some(r) => r,
            None => {
                defaults = default_ask();
                &defaults
            }
        };
        verb == "message"
            && on_another_node(who, target)
            && rules.iter().any(|r| {
                r.to.as_ref().is_some_and(|t| t.items().iter().any(|i| i == ANOTHER_MACHINE))
                    && self.covers(scope, (&r.who, &r.except, &r.can, &r.to), (who, verb, target))
            })
    }

    /// Who decides a request for `who` doing `verb` to `target` (sc-10116): `person:<handle>` or `team:<name>`, or
    /// None for the tenant's admins. The first matching `ask:` rule that says (`approvers:`) decides; otherwise the
    /// owner of what it's about when a person or team owns it, the tenant's admins when the tenant does, and the asking
    /// agent's owner only when nobody does (and never for a `sensitive` tool, which nobody's agent approves for itself).
    pub fn approvers_in(
        &self,
        scope: Option<Scope>,
        (who, verb, target): (&str, &str, &str),
        sensitive: bool,
    ) -> Option<String> {
        let named = self
            .file
            .ask
            .iter()
            .flatten()
            .filter(|r| self.covers(scope, (&r.who, &r.except, &r.can, &r.to), (who, verb, target)))
            .find_map(|r| r.approvers.clone());
        let owned = |o: String| (o.starts_with("person:") || o.starts_with("team:")).then_some(o);
        // Nobody's thing goes to the asking agent's owner only while one person signs in, or when that owner is an
        // admin: a member never approves her own agent into a machine nobody owns (sc-10253).
        let asker_decides = |o: &str| scope.is_none_or(|s| Compiled::one_person(s) || Compiled::admin(s, o));
        match named.as_deref() {
            Some("admins") => None,
            Some("owner") | None => match self.owner_of(scope, target) {
                o if o.is_empty() && !sensitive => {
                    let asker = self.owner_of(scope, who);
                    if asker_decides(&asker) { owned(asker) } else { None }
                }
                o => owned(o),
            },
            Some(_) => named,
        }
    }

    /// Whether `who` doing `verb` to `target` must say why.
    pub fn needs_justification(&self, who: &str, verb: &str, target: &str) -> bool {
        self.needs_justification_in(None, who, verb, target)
    }

    pub fn needs_justification_in(&self, scope: Option<Scope>, who: &str, verb: &str, target: &str) -> bool {
        let now = crate::db::now_ms();
        self.file.justify.iter().any(|r| {
            r.until.as_deref().is_none_or(|u| parse_until(u).is_ok_and(|t| now < t))
                && self.covers(scope, (&r.who, &r.except, &r.can, &r.to), (who, verb, target))
        })
    }

    /// Whether an `allow` rule names `who` itself (not a pattern or a group), with `verb` and `target`: what an
    /// operator writes to let one particular plugin do something nothing else may.
    pub fn names_exactly(&self, who: &str, verb: &str, target: &str) -> bool {
        self.file.allow.iter().any(|r| {
            r.who.items().iter().any(|w| w == who)
                && r.can.items().iter().any(|c| c == verb)
                && r.to.as_ref().is_some_and(|t| t.items().iter().any(|x| x == target))
        })
    }

    /// Why `who` may not `verb` `target` although `d` (the rules' decision) allows it. Subscribing to
    /// `channel:people` takes a plugin that an `allow` rule names exactly: a default, a pattern or a group doesn't count,
    /// since its events carry people's addresses and what was said to them. The live check
    /// (`mentions::may_subscribe`) and `acl test` and `acl explain` all decide with this, so a preview never says allow
    /// where the control plane refuses.
    pub fn people_refusal(&self, d: &Decided, who: &str, verb: &str, target: &str) -> Option<String> {
        if verb != "subscribe" || !PRIVATE_CHANNELS.contains(&target) || !d.allowed {
            return None;
        }
        let named = who.starts_with("plugin:")
            && !who.contains('*')
            && d.because.iter().any(|b| b.starts_with("allow["))
            && self.names_exactly(who, verb, target);
        (!named).then(|| {
            format!(
                "only a plugin an allow rule names exactly may subscribe to {target} (who: plugin:<name>@<node>; \
                 a default, a pattern or a group doesn't count)"
            )
        })
    }

    /// The roles with `activation: window` that `name` is one of the agents of.
    pub fn window_roles(&self, name: &str) -> Vec<&str> {
        if name.starts_with("person:") {
            return vec![];
        }
        self.file
            .roles
            .iter()
            .filter(|(_, r)| r.windowed() && r.who.items().iter().any(|w| crate::acl::glob(w, name)))
            .map(|(n, _)| n.as_str())
            .collect()
    }

    /// Whether `who` may ask for `role`'s window (or close it early): the role's own agents, and its `asked_by:`.
    pub fn may_ask_window(&self, role: &str, who: &str) -> bool {
        let Some(r) = self.file.roles.get(role) else { return false };
        r.who.items().iter().any(|w| crate::acl::glob(w, who))
            || r.asked_by.as_ref().is_some_and(|a| self.matches(&a.items(), who))
    }

    /// Whether messages from `who` are delivered as outside data.
    pub fn untrusted(&self, who: &str) -> bool {
        self.matches(&self.file.untrusted, who)
    }

    /// The tightest message limits that apply to `who`.
    pub fn limits_for(&self, who: &str) -> (Option<u32>, Option<u32>) {
        let mut per_hour: Option<u32> = None;
        let mut distinct: Option<u32> = None;
        for l in self.file.limits.iter().filter(|l| self.matches(&l.who.items(), who)) {
            if let Some(n) = l.messages_per_hour {
                per_hour = Some(per_hour.map_or(n, |p| p.min(n)));
            }
            if let Some(n) = l.distinct_recipients_per_hour {
                distinct = Some(distinct.map_or(n, |p| p.min(n)));
            }
        }
        (per_hour, distinct)
    }

    /// The tightest start limits that apply to `who`: (per hour, per day).
    pub fn start_limits_for(&self, who: &str) -> (Option<u32>, Option<u32>) {
        let tightest = |a: Option<u32>, b: Option<u32>| match (a, b) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let (mut hour, mut day) = (None, None);
        for l in self.file.limits.iter().filter(|l| self.matches(&l.who.items(), who)) {
            hour = tightest(hour, l.starts_per_hour);
            day = tightest(day, l.starts_per_day);
        }
        (hour, day)
    }

    /// Decide whether `who` may `verb` `target`, without a tenant's membership. `reply` is true when `target` messaged
    /// `who` within the reply window.
    pub fn decide(&self, who: &str, verb: &str, target: &str, reply: bool) -> anyhow::Result<Decided> {
        self.decide_in(None, who, verb, target, reply)
    }

    /// Why the scope's tenant refuses before reading any rule: a subject that isn't a member (except between agents,
    /// where it's `outside`), or a member agent that's also a member elsewhere under `agents_elsewhere: deny`.
    pub fn refused_up_front(&self, scope: Scope, who: &str, target: &str) -> Option<String> {
        let (t, f) = (scope.tenant, scope.fleet);
        let member = scope.member(who);
        // A service is a member only of its token's tenant: anywhere else it's refused, even towards an agent.
        let service = crate::directory::is_service_sender(who);
        if !member && (who.starts_with("person:") || service || !crate::directory::is_agent_side(target)) {
            return Some(format!("{who} isn't a member of {}", t.slug));
        }
        if self.file.agents_elsewhere.as_deref() == Some("deny") {
            for n in [who, target] {
                if crate::directory::is_agent_side(n) && t.is_member(f, n) && f.elsewhere(&t.id, n) {
                    return Some(format!(
                        "{n} is also a member of another tenant, and {} refuses those (agents_elsewhere: deny)",
                        t.slug
                    ));
                }
            }
        }
        None
    }

    /// Decide in a tenant: membership first, then the policy's rules.
    pub fn decide_in(
        &self,
        scope: Option<Scope>,
        who: &str,
        verb: &str,
        target: &str,
        reply: bool,
    ) -> anyhow::Result<Decided> {
        self.decide_at(scope, (who, verb, target), reply, crate::db::now_ms())
    }

    /// [`Compiled::decide_in`] at a given time (milliseconds), for rules with an `until:`. All of it on a stack with room
    /// ([`with_stack`]): building the request's entities checks their attributes as deeply as deciding does, and
    /// failed the same way ("in attribute `owner` of …: recursion limit reached") when called deep in a request.
    pub fn decide_at(
        &self,
        scope: Option<Scope>,
        (who, verb, target): (&str, &str, &str),
        reply: bool,
        now: i64,
    ) -> anyhow::Result<Decided> {
        with_stack(|| self.decide_at_here(scope, (who, verb, target), reply, now))
    }

    fn decide_at_here(
        &self,
        scope: Option<Scope>,
        (who, verb, target): (&str, &str, &str),
        reply: bool,
        now: i64,
    ) -> anyhow::Result<Decided> {
        anyhow::ensure!(VERBS.contains(&verb), "unknown verb {verb}");
        if let Some(s) = scope
            && let Some(r) = self.refused_up_front(s, who, target)
        {
            return Ok(Decided {
                allowed: false,
                because: vec![r],
                audit_would_deny: vec![],
                deny_rule: false,
                unmatched: false,
                left_out: false,
            });
        }
        let person = who.starts_with("person:");
        // An outside agent goes by its address as the plane keeps it (name and label lower-cased, sc-12800).
        let outside_agent = |n: &str| scope.and_then(|s| s.tenant.outside_agent(n)).is_some();
        let as_kept = |n: &str| if outside_agent(n) { n.to_lowercase() } else { n.to_string() };
        let kept = (as_kept(who), as_kept(target));
        let (who, target) = (kept.0.as_str(), kept.1.as_str());
        let principal = uid("Agent", who);
        let resource = uid("Target", target);
        let (who_owner, target_owner) = (self.owner_of(scope, who), self.owner_of(scope, target));
        let attrs = |n: &str, owner: &str| {
            HashMap::from([
                ("name".to_string(), RestrictedExpression::new_string(n.to_string())),
                ("person".to_string(), RestrictedExpression::new_bool(n.starts_with("person:"))),
                // Someone who never signs in (`person add`): the defaults for people and admins leave them out.
                (
                    "automation".to_string(),
                    RestrictedExpression::new_bool(
                        Compiled::person(scope, n).is_some_and(|(_, p)| p.role == crate::people::AUTOMATION),
                    ),
                ),
                ("owner".to_string(), RestrictedExpression::new_string(owner.to_string())),
                ("outside".to_string(), RestrictedExpression::new_bool(Compiled::outside(scope, n))),
                ("outside_agent".to_string(), RestrictedExpression::new_bool(outside_agent(n))),
                ("sealed".to_string(), RestrictedExpression::new_bool(crate::session_rules::sealed(scope, n))),
                ("node".to_string(), RestrictedExpression::new_string(n.rsplit_once('@').map_or("", |x| x.1).into())),
            ])
        };
        let parents = |n: &str| -> HashSet<EntityUid> {
            let mut out: HashSet<EntityUid> = self.group_names(scope, n).iter().map(|g| uid("Group", g)).collect();
            out.extend(Compiled::teams(scope, n).iter().map(|t| uid("Team", t)));
            if let Some((_, p)) = Compiled::person(scope, n) {
                out.insert(uid("Role", &p.role));
            }
            if let Some(m) = self.machine_of(scope, n) {
                out.insert(uid("Machine", &format!("{}/{}", m.provisioner, m.profile)));
                out.insert(uid("Machine", &format!("{}/*", m.provisioner)));
            }
            out
        };
        let (who_parents, target_parents) = (parents(who), parents(target));
        let mut others: HashSet<EntityUid> = self.file.groups.keys().map(|g| uid("Group", g)).collect();
        others.extend(who_parents.iter().cloned());
        others.extend(target_parents.iter().cloned());
        let p = Entity::new(principal.clone(), attrs(who, &who_owner), who_parents)?;
        let r = Entity::new(resource.clone(), attrs(target, &target_owner), target_parents)?;
        let others: Vec<Entity> = others
            .into_iter()
            .map(|u| Entity::new(u, HashMap::new(), HashSet::new()).map_err(|e| anyhow::anyhow!("{e}")))
            .collect::<anyhow::Result<_>>()?;
        let entities = Entities::from_entities([p, r].into_iter().chain(others), None)?;
        let same_owner = !who_owner.is_empty() && who_owner == target_owner;
        // Every session the request reaches is one `who` started: `children` in `to`.
        let child = scope.is_some_and(|s| s.child);
        let team_owns =
            target_owner.strip_prefix("team:").is_some_and(|t| person && Compiled::teams(scope, who).contains(t));
        // The default leaves out a sensitive tool given to someone else's agent (`default_leaves_out`): it takes a rule
        // with `confirm_sensitive: true`, or a strong approval (sc-9039). A plane of one person keeps it.
        let sensitive = scope.is_some_and(|s| s.sensitive && !Compiled::one_person_exempt(s, who));
        // An outside agent reaches nothing by default, and nothing reaches it: only rules that name it (sc-12800).
        let reach = !person
            && !outside_agent(who)
            && !outside_agent(target)
            && Compiled::agent_reach(scope, (who, verb, target), &who_owner, &target_owner, self.names_owners(target));
        let member_of_team = !person && Compiled::team_agent_to_member(scope, &who_owner, &target_owner);
        let context = Context::from_pairs([
            // A reply to an outside agent is only ever one named by its message's ID (`outside_reply`, sc-12802): the
            // reply window between sessions never reaches one, nor exempts a message to one from an only list.
            ("reply".to_string(), RestrictedExpression::new_bool(reply && !outside_agent(target))),
            ("outside_reply".to_string(), RestrictedExpression::new_bool(reply && outside_agent(target))),
            ("same_owner".to_string(), RestrictedExpression::new_bool(same_owner)),
            ("machine_owner".to_string(), RestrictedExpression::new_bool(self.machine_owner(scope, who, target))),
            ("child".to_string(), RestrictedExpression::new_bool(child)),
            ("another_machine".to_string(), RestrictedExpression::new_bool(on_another_node(who, target))),
            ("team_owns".to_string(), RestrictedExpression::new_bool(team_owns)),
            ("reach".to_string(), RestrictedExpression::new_bool(reach)),
            ("member_of_team".to_string(), RestrictedExpression::new_bool(member_of_team)),
            ("now".to_string(), RestrictedExpression::new_long(now)),
            // On a plane of one person, unconfirmed rules keep sensitive tools too: nothing changes there.
            ("sensitive".to_string(), RestrictedExpression::new_bool(sensitive)),
            ("default_leaves_out".to_string(), RestrictedExpression::new_bool(sensitive)),
            ("strict".to_string(), RestrictedExpression::new_bool(scope.is_some_and(|s| s.strict || s.hard))),
            ("hard".to_string(), RestrictedExpression::new_bool(scope.is_some_and(|s| s.hard))),
        ])?;
        let request = Request::new(principal, uid("Action", verb), resource, context, None)?;
        let authorizer = Authorizer::new();
        let resp = with_stack(|| authorizer.is_authorized(&request, &self.enforced, &entities));
        if let Some(e) = resp.diagnostics().errors().next() {
            anyhow::bail!("deciding: {e}");
        }
        let allowed = resp.decision() == Decision::Allow;
        let deny_rule = !allowed && resp.diagnostics().reason().any(|id| id.to_string().starts_with("deny["));
        let mut because: Vec<String> = resp.diagnostics().reason().map(|id| self.describe(id)).collect();
        because.sort();
        let unmatched = !allowed && because.is_empty();
        // An allow that would have let it, but isn't confirmed for sensitive tools: say so.
        if !allowed && because.is_empty() && sensitive {
            for (i, r) in self.file.allow.iter().enumerate() {
                if !r.confirm_sensitive
                    && r.until.as_deref().is_none_or(|u| parse_until(u).is_ok_and(|t| now < t))
                    && self.covers(scope, (&r.who, &r.except, &r.can, &r.to), (who, verb, target))
                {
                    because.push(format!(
                        "allow[{i}] would allow it, but {target} is a sensitive tool and {who} isn't its owner's \
                         agent: the rule needs confirm_sensitive: true"
                    ));
                }
            }
        }
        // The default would have reached it, but it's a sensitive tool someone else (or nobody) owns: say so.
        let left_out = !allowed && because.is_empty() && reach && sensitive && self.file.default == "allow";
        if left_out {
            let whose = match target_owner.as_str() {
                "tenant" => "the tenant's node",
                "" => "a node nobody owns",
                _ => "someone else's node",
            };
            because.push(format!(
                "the default leaves out {target}: a sensitive tool on {whose} needs a rule with confirm_sensitive: true \
                 (or an approval)"
            ));
        }
        if because.is_empty() && !allowed && !person && verb == "subscribe" && target_owner.is_empty() {
            because.push(format!(
                "{target} has no owner, and on a control plane with several people only admins' agents (and those on \
                 machines nobody owns) hear such a channel: give it an owner (owners:) or allow it with a rule"
            ));
        }
        if because.is_empty() && !allowed {
            because.push(if person {
                match self.file.default_people.as_deref().unwrap_or("own") {
                    "own" => "no rule allows it (people may do only what they own, and read, chat in and start \
                              their teams' sessions, unless a rule allows more)"
                        .into(),
                    _ => "no rule allows it (the default for people is deny)".into(),
                }
            } else {
                "no rule allows it (the default is deny)".into()
            });
        }
        let mut audit_would_deny = vec![];
        if allowed {
            let a = with_stack(|| authorizer.is_authorized(&request, &self.audit, &entities));
            if a.decision() == Decision::Deny {
                audit_would_deny = a.diagnostics().reason().map(|id| self.describe(id)).collect();
                audit_would_deny.sort();
            }
        }
        Ok(Decided { allowed, because, audit_would_deny, deny_rule, unmatched, left_out })
    }

    fn describe(&self, id: &PolicyId) -> String {
        let id = id.to_string();
        match self.notes.get(&id) {
            Some(n) => format!("{id} ({n})"),
            None => id,
        }
    }
}

/// Whether pattern `p` matches `name`: people only through a `person:` pattern, so `*` and `*@laptop` never do.
fn subject_glob(p: &str, name: &str) -> bool {
    if name.starts_with("person:") != p.starts_with("person:") {
        return false;
    }
    crate::acl::glob(p, name)
}

fn uid(kind: &str, id: &str) -> EntityUid {
    EntityUid::from_type_name_and_id(
        EntityTypeName::from_str(kind).expect("a fixed type name"),
        EntityId::from_str(id).expect("any string is an entity id"),
    )
}

#[path = "policy_cases.rs"]
mod cases;
pub use cases::*;

#[cfg(test)]
#[path = "policy_channel_tests.rs"]
mod channel_tests;
#[cfg(test)]
#[path = "policy_endpoint_tests.rs"]
mod endpoint_tests;
#[cfg(test)]
#[path = "policy_outside_agent_tests.rs"]
mod outside_agent_tests;

/// The path an Executor `call` target names without its `tools.` prefix (`tool:executor/call/google.gmail.send@gate`),
/// if it does: None for one with the prefix, a glob that starts with one, and any other target.
fn bare_executor_path(target: &str) -> Option<&str> {
    let path = target.strip_prefix("tool:executor/call/")?;
    let path = path.split_once('@').map_or(path, |(p, _)| p);
    (!path.is_empty() && !path.starts_with("tools.") && !path.starts_with('*')).then_some(path)
}

#[cfg(test)]
mod tests {
    /// The plane and the receiving node read a policy's rules for single sessions from the same text the same way:
    /// a node that read them more loosely would let through what a hostile plane passes on (hosted audit, sc-9495).
    #[test]
    fn the_plane_reads_the_rules_for_single_sessions_as_a_node_reads_the_signed_text() {
        let tricky = "version: 2\ndefault: allow\ngroups:\n  quiet: [secret@home, \"vault-*@home\"]\ndeny:\n  - { who: \"*\", can: message, to: group:quiet, except: ops@home }\n  - { who: worker@build, can: message, to: review@home, until: \"2030-01-01\" }\nonly:\n  - { who: lead@home, can: message, to: inbox@home }\nallow:\n  - { who: [a@x, b@y], can: message, to: c@z }\n";
        for text in [include_str!("../../../deploy/examples/policy.yaml"), tricky] {
            let raw: serde_json::Value = yaml_serde::from_str(text).unwrap();
            let node = fleetlayer_protocol::session_rules::extract(&raw).unwrap();
            assert_eq!(Compiled::parse(text).unwrap().sessions.canonical(), node.canonical());
        }
    }

    #[test]
    fn a_policy_that_names_agents_sessions_one_by_one_blocks_sealing() {
        let c = |rules: &str| Compiled::parse(&format!("version: 2\ndefault: deny\n{rules}")).unwrap();
        assert_eq!(c("").blocks_sealing(), None);
        let by_node = "allow:\n  - { who: \"*@home\", can: message, to: \"*@build-*\" }\n  - { who: person:sam, can: read, to: \"*\" }\n  - { who: \"plugin:runner@*\", can: use_tool, to: [\"tool:browser@laptop\", \"command:deploy@build\"] }\n";
        assert_eq!(c(by_node).blocks_sealing(), None, "by node, by person and everything are fine");
        let to_tab = "deny:\n  - { who: \"*\", can: read, to: secret@home }\n";
        let m = c(to_tab).blocks_sealing().unwrap();
        assert!(m.contains("secret@home") && m.contains("`*@home`"), "{m}");
        let who_tab = "allow:\n  - { who: \"worker-*@build\", can: read, to: \"*@home\" }\n";
        assert!(c(who_tab).blocks_sealing().unwrap().contains("worker-*@build"));
        let message_tab = "deny:\n  - { who: \"*\", can: message, to: secret@home }\n";
        assert_eq!(
            c(message_tab).blocks_sealing(),
            None,
            "a rule for single sessions is the receiving node's to check"
        );
        let group = "groups:\n  reviewers: [review@home, person:sam]\nallow:\n  - { who: group:reviewers, can: read, to: \"*\" }\n";
        let m = c(group).blocks_sealing().unwrap();
        assert!(m.contains("review@home (in group reviewers)") && !m.contains("person:sam"), "{m}");
        let kids = "allow:\n  - { who: \"*\", can: message, to: children }\n";
        assert_eq!(c(kids).blocks_sealing(), None, "children go by session ID");
        assert_eq!(c(kids).names_sessions_on("home"), None, "nor does it stop a sealed start");
        let untrusted = "untrusted: [\"web@home\"]\n";
        assert!(c(untrusted).blocks_sealing().unwrap().contains("web@home (in untrusted)"));
        let untrusted_group = "groups:\n  web: [web@home]\nuntrusted: [group:web]\n";
        assert!(c(untrusted_group).blocks_sealing().unwrap().contains("web@home (in group web, in untrusted)"));
        let except = "allow:\n  - { who: \"*@home\", except: web@home, can: use_tool, to: \"tool:browser@laptop\" }\n";
        assert!(c(except).blocks_sealing().unwrap().contains("web@home"), "a session left out of a rule");
        let sync = "allow:\n  - { who: \"*@home\", can: sync, to: \"sync:notes@laptop\" }\n  - { who: \"-@home\", can: message, to: \"*@home\" }\n";
        assert_eq!(c(sync).blocks_sealing(), None, "a sync bundle and a node's shell aren't sessions");
        let tool_tab = "allow:\n  - { who: \"tool:x@home\", can: message, to: \"*@home\" }\n";
        assert!(c(tool_tab).blocks_sealing().is_some(), "as a subject, a tab could be called tool:x");
        assert_eq!(Compiled::parse(BUILTIN).unwrap().blocks_sealing(), None, "the built-in policy names no session");
    }

    #[test]
    fn a_node_that_seals_its_own_names_is_blocked_only_by_rules_naming_its_sessions() {
        let c = |rules: &str| Compiled::parse(&format!("version: 2\ndefault: deny\n{rules}")).unwrap();
        let tab_on_home = "allow:\n  - { who: \"review@home\", can: read, to: \"*@build\" }\n";
        let m = c(tab_on_home).blocks_sealing_on("home").unwrap();
        assert!(m.starts_with("home's session names can't be sealed") && m.contains("review@home"), "{m}");
        assert_eq!(c(tab_on_home).blocks_sealing_on("build"), None, "a tab on another node doesn't stop build");
        let glob = "deny:\n  - { who: \"*\", can: read, to: \"secret@*\" }\n";
        assert!(c(glob).blocks_sealing_on("laptop").is_some(), "a tab on every node names laptop's too");
        let by_node = "allow:\n  - { who: \"*@home\", can: message, to: \"*@build\" }\n";
        assert_eq!(c(by_node).blocks_sealing_on("home"), None);
    }

    #[test]
    fn a_policy_that_names_sessions_on_a_node_is_found() {
        let c = |extra: &str| Compiled::parse(&format!("version: 2\ndefault: allow\nask: []\n{extra}")).unwrap();
        assert_eq!(c("").names_sessions_on("home"), None);
        let every = "deny:\n  - { who: \"triage@*\", can: start, to: \"*@home\" }\n";
        assert_eq!(c(every).names_sessions_on("home"), None, "every session there alike");
        let one = "deny:\n  - { who: \"triage@*\", can: start, to: [\"*@laptop\", \"review@home\"] }\n";
        assert_eq!(c(one).names_sessions_on("home").as_deref(), Some("review@home"));
        assert_eq!(c(one).names_sessions_on("laptop"), None);
        let glob = "allow:\n  - { who: \"*@*\", can: start, to: \"worker-*@h*\" }\n";
        assert_eq!(c(glob).names_sessions_on("home").as_deref(), Some("worker-*@h*"));
        let group = "groups:\n  reviewers: [\"review@home\"]\ndeny:\n  - { who: \"x@y\", can: read, to: \"group:reviewers\" }\n";
        assert_eq!(c(group).names_sessions_on("home").as_deref(), Some("review@home"));
        use fleetlayer_protocol::session_rules::glob as g;
        assert!(g("a*b*c", "aXbYc") && !g("a*b", "ab-c") && g("*", ""));
    }

    use super::*;

    const POLICY: &str = r#"
version: 2
default: allow
groups:
  untrusted-input: ["*@triage", "*@scraper"]
  people: ["*@laptop", "*@server"]
deny:
  - who: group:untrusted-input
    can: [use_tool, sync]
    why: agents that read untrusted text get no tools
only:
  - who: "*@scraper"
    can: message
    to: ["research@laptop", "homeserver@server"]
allow:
  - who: group:people
    can: [message]
    to: "*"
untrusted: [group:untrusted-input]
limits:
  - who: group:untrusted-input
    messages_per_hour: 60
  - who: "*@scraper"
    messages_per_hour: 20
    distinct_recipients_per_hour: 3
audit:
  only:
    - who: "*@server"
      can: message
      to: ["*@server"]
"#;

    fn policy() -> Compiled {
        Compiled::parse(POLICY).unwrap()
    }

    #[test]
    fn deny_wins_whatever_the_order() {
        let p = policy();
        let d = p.decide("inbox@triage", "use_tool", "tool:browser@laptop", false).unwrap();
        assert!(!d.allowed);
        assert_eq!(d.because, ["deny[0] (agents that read untrusted text get no tools)"]);
        // Allowed by the default, the broad allow for people doesn't matter for tools.
        assert!(p.decide("billing@laptop", "use_tool", "tool:browser@laptop", false).unwrap().allowed);
    }

    #[test]
    fn only_limits_targets_but_replies_pass() {
        let p = policy();
        assert!(p.decide("x@scraper", "message", "research@laptop", false).unwrap().allowed);
        let d = p.decide("x@scraper", "message", "billing@laptop", false).unwrap();
        assert!(!d.allowed);
        assert_eq!(d.because, ["only[0]"]);
        assert!(p.decide("x@scraper", "message", "billing@laptop", true).unwrap().allowed, "a reply passes");
        assert!(p.decide("x@scraper", "read", "billing@laptop", false).unwrap().allowed, "only limits its verbs");
    }

    #[test]
    fn a_default_deny_needs_an_allow() {
        let p = Compiled::parse(
            "version: 2\ndefault: deny\nallow:\n  - { who: \"*@laptop\", can: message, to: \"*@laptop\" }\n",
        )
        .unwrap();
        assert!(p.decide("a@laptop", "message", "b@laptop", false).unwrap().allowed);
        let d = p.decide("a@laptop", "message", "b@server", false).unwrap();
        assert!(!d.allowed);
        assert_eq!(d.because, ["no rule allows it (the default is deny)"]);
    }

    #[test]
    fn audit_rules_record_without_refusing() {
        let p = policy();
        let d = p.decide("ci@server", "message", "planning@laptop", false).unwrap();
        assert!(d.allowed);
        assert_eq!(d.audit_would_deny, ["audit.only[0]"]);
        assert!(p.decide("ci@server", "message", "logs@server", false).unwrap().audit_would_deny.is_empty());
    }

    #[test]
    fn untrusted_marking_and_the_tightest_limits() {
        let p = policy();
        assert!(p.untrusted("x@scraper"));
        assert!(!p.untrusted("x@laptop"));
        assert_eq!(p.limits_for("x@scraper"), (Some(20), Some(3)));
        assert_eq!(p.limits_for("x@triage"), (Some(60), None));
        assert_eq!(p.limits_for("x@laptop"), (None, None));
        assert_eq!(p.start_limits_for("x@laptop"), (None, None));
        let starts = Compiled::parse(
            "version: 2\ndefault: allow\nlimits:\n  - { who: \"plugin:runner@*\", starts_per_day: 3 }\n  - { who: \"*\", starts_per_hour: 10, starts_per_day: 5 }\n",
        )
        .unwrap();
        assert_eq!(starts.start_limits_for("plugin:runner@agents"), (Some(10), Some(3)), "the tightest of each");
        assert_eq!(starts.start_limits_for("planning@laptop"), (Some(10), Some(5)));
    }

    #[test]
    fn bad_policies_are_refused_with_a_reason() {
        let bad =
            |extra: &str| Compiled::parse(&format!("version: 2\ndefault: allow\n{extra}")).err().unwrap().to_string();
        assert!(bad("deny:\n  - { who: \"group:nope\", can: message }\n").contains("unknown group nope"));
        assert!(bad("deny:\n  - { who: \"*@x\", can: fly }\n").contains("unknown verb fly"));
        assert!(bad("deny:\n  - { who: \"nonsense\", can: message }\n").contains("isn't"));
        assert!(Compiled::parse("version: 1\ndefault: allow\n").is_err());
        assert!(bad("deni: []\n").contains("unknown field"));
    }

    #[test]
    fn names_with_quotes_cant_break_out_of_a_policy() {
        let p = Compiled::parse(
            "version: 2\ndefault: allow\ndeny:\n  - { who: \"a\\\" || true || \\\"@x\", can: message }\n",
        )
        .unwrap();
        assert!(p.decide("b@y", "message", "c@z", false).unwrap().allowed, "the quote stays inside the string");
    }

    #[test]
    fn except_exempts_a_runner_from_a_deny() {
        let p = Compiled::parse(
            "version: 2\ndefault: allow\ndeny:\n  - { who: \"*@triage\", except: \"plugin:runner@triage\", can: start }\n",
        )
        .unwrap();
        assert!(!p.decide("inbox@triage", "start", "x@laptop", false).unwrap().allowed);
        assert!(p.decide("plugin:runner@triage", "start", "x@laptop", false).unwrap().allowed);
    }

    #[test]
    fn the_presence_docs_access_example_decides_as_they_say() {
        // docs/plugins/presence.md, "## Access": the yaml block, under a policy that allows the rest.
        let doc = include_str!("../../../docs/plugins/presence.md");
        let access = &doc[doc.find("## Access").expect("an Access section")..];
        let start = access.find("```yaml\n").expect("a yaml block") + 8;
        let block = &access[start..start + access[start..].find("```").unwrap()];
        let p = Compiled::parse(&format!(
            "version: 2\ndefault: allow\ngroups:\n  untrusted-input: [\"*@triage\"]\n{block}"
        ))
        .unwrap();
        let may = |who: &str, to: &str| p.decide(who, "call", to, false).unwrap().allowed;
        assert!(may("-@hub", "tool:presence/seen/alice@hub"), "the deck's service reports looks");
        assert!(!may("planning@laptop", "tool:presence/seen/alice@hub"), "nobody else does");
        assert!(!may("inbox@triage", "tool:presence/set/alice@hub"));
        assert!(!may("inbox@triage", "tool:presence/plan_add/alice@hub"));
        assert!(may("inbox@triage", "tool:presence/get/alice@hub"), "it may still read");
        assert!(may("planning@laptop", "tool:presence/set/alice@hub"), "the person's own fleet sets it");
    }

    #[test]
    fn suggestions_list_what_each_subject_did() {
        let seen = vec![
            ("inbox@triage".to_string(), "message".to_string(), "billing@laptop".to_string()),
            ("inbox@triage".to_string(), "message".to_string(), "ci@laptop".to_string()),
            ("other@triage".to_string(), "message".to_string(), "ci@laptop".to_string()),
            ("ci@laptop".to_string(), "use_tool".to_string(), "tool:browser@laptop".to_string()),
        ];
        let by_node = suggest(&seen, true);
        assert!(
            by_node.contains("who: \"*@triage\"\n    can: message\n    to: [\"billing@laptop\", \"ci@laptop\"]"),
            "{by_node}"
        );
        assert!(by_node.contains("can: use_tool\n    to: [\"tool:browser@laptop\"]"));
        // The suggestion parses as rules.
        let p = Compiled::parse(&format!("version: 2\ndefault: allow\n{by_node}")).unwrap();
        assert!(!p.decide("x@triage", "message", "finances@laptop", false).unwrap().allowed);
        assert!(suggest(&[], true).starts_with("# Nothing"));
    }

    /// An Executor rule written without the tools. prefix never matches behind a gate with `target_prefix:`, so acl apply
    /// says so (sc-11935); one with the prefix, a glob, and other tools' targets pass.
    #[test]
    fn an_executor_path_without_its_prefix_is_warned_about() {
        let p = Compiled::parse(
            "version: 2\ndefault: allow\ndeny:\n  - { who: \"*\", can: call, to: \"tool:executor/call/google.gmail.send@gate\" }\n  \
             - { who: \"*\", can: call, to: [\"tool:executor/call/tools.google.gmail.trash@gate\", \"tool:executor/call/*@gate\", \
             \"tool:other/call/google.x@gate\", \"tool:executor/execute@gate\"] }\nask:\n  - { who: \"*\", can: call, \
             to: \"tool:executor/call/slack.post@*\", for: once }\n",
        )
        .unwrap();
        let w = p.warnings();
        assert_eq!(w.len(), 2, "{w:?}");
        assert!(w[0].starts_with("deny[0]") && w[0].contains("\"google.gmail.send\""), "{w:?}");
        assert!(w[1].starts_with("ask[0]") && w[1].contains("tools.slack.post"), "{w:?}");
    }

    #[test]
    fn a_timed_approval_of_tool_calls_is_warned_about() {
        let p = Compiled::parse(
            "version: 2\ndefault: allow\nask:\n  - { who: \"*\", can: call, to: \"tool:e/execute@*\", for: 1h }\n  \
             - { who: \"*\", can: [call], to: \"tool:e/call/*@*\", for: once }\n  - { who: \"*\", can: start, for: 10m }\n",
        )
        .unwrap();
        let w = p.warnings();
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].starts_with("ask[0]") && w[0].contains("for 1h"), "{w:?}");
    }

    #[test]
    fn approvals_are_on_by_default_and_off_with_an_empty_list() {
        let base = "version: 2\ndefault: allow\n";
        let p = Compiled::parse(base).unwrap();
        assert_eq!(p.ask_for("a@x", "start", "b@y"), Some(600_000));
        assert_eq!(p.ask_for("a@x", "use_tool", "tool:browser@y"), Some(30 * 86_400_000));
        assert_eq!(p.ask_for("a@x", "run", "command:deploy@y"), Some(ONCE), "each run of a shared command");
        // A message to another node asks, once per pair (sc-11020); one on the same node never does.
        assert_eq!(p.ask_for("a@x", "message", "b@y"), Some(30 * 86_400_000));
        assert_eq!(p.ask_for("a@x", "message", "b@x"), None);
        assert_eq!(p.ask_for("person:ada", "message", "b@y"), None, "a person's own words");
        assert_eq!(p.ask_for("a@x", "message", "b@y@alpha"), None, "a connected fleet's: its pairs decide");
        assert!(p.asks_per_pair(None, "a@x", "message", "b@y"));
        let off = Compiled::parse(&format!("{base}ask: []\n")).unwrap();
        assert_eq!(off.ask_for("a@x", "start", "b@y"), None);
        let some =
            Compiled::parse(&format!("{base}ask:\n  - {{ who: \"*@triage\", can: message, for: 2h }}\n")).unwrap();
        assert_eq!(some.ask_for("x@triage", "message", "b@y"), Some(7_200_000));
        assert_eq!(some.ask_for("x@laptop", "message", "b@y"), None);
        assert!(Compiled::parse(&format!("{base}ask:\n  - {{ who: \"*\", can: start, for: soon }}\n")).is_err());
    }

    #[test]
    fn justifications_are_required_by_rule_and_checked() {
        let p = Compiled::parse(
            "version: 2\ndefault: allow\njustify:\n  - { who: \"*\", can: use_tool, to: \"tool:browser@*\" }\n",
        )
        .unwrap();
        assert!(p.needs_justification("a@x", "use_tool", "tool:browser@laptop"));
        assert!(!p.needs_justification("a@x", "use_tool", "tool:db@laptop"));
        assert!(!p.needs_justification("a@x", "message", "b@y"));
        assert!(check_justification("Checking the invoice page renders for sc-1234").is_ok());
        assert!(check_justification("because").unwrap_err().contains("too short"));
        assert!(check_justification("two lines of text\nare not one line").is_err());
        assert!(check_justification("hidden\u{202e}override characters here").unwrap_err().contains("hidden"));
    }

    /// `children`: a session may act on the sessions it started (by their newest start), and nobody else's; a deny
    /// still wins, and `children` can't name who asks (sc-8109).
    #[test]
    fn children_are_the_sessions_a_subject_started() {
        let text = "version: 2\ndefault: deny\nallow:\n  - { who: \"*\", can: [close, read], to: [children] }\n\
                    deny:\n  - { who: \"*\", can: close, to: \"vault@*\" }\n";
        let p = Compiled::parse(text).unwrap();
        assert!(p.uses_children());
        assert!(!Compiled::parse(BUILTIN).unwrap().uses_children());
        let case = |from: &str, can: &str, to: &str, started: Option<&str>, expect: &str| Case {
            from: from.into(),
            can: can.into(),
            to: to.into(),
            expect: expect.into(),
            reply: false,
            role: None,
            teams: vec![],
            owner: None,
            started_by: started.map(str::to_string),
        };
        let cases = [
            case("homeserver@mac", "close", "scratch@agents", Some("homeserver@mac"), "allow"),
            case("homeserver@mac", "read", "scratch@agents", Some("homeserver@mac"), "allow"),
            case("-@mac", "close", "scratch@agents", Some("-@mac"), "allow"),
            case("other@mac", "close", "scratch@agents", Some("homeserver@mac"), "deny"),
            case("homeserver@mac", "close", "scratch@agents", None, "deny"),
            case("homeserver@mac", "message", "scratch@agents", Some("homeserver@mac"), "deny"),
            case("homeserver@mac", "close", "vault@agents", Some("homeserver@mac"), "deny"),
        ];
        assert_eq!(run_cases(&p, &cases, None).unwrap(), Vec::<String>::new());
        let e = Compiled::parse("version: 2\ndefault: deny\nallow:\n  - { who: children, can: read, to: \"*\" }\n")
            .err()
            .unwrap();
        assert!(e.to_string().contains("`children` names targets"), "{e}");
    }

    /// The company policy from `docs/sso.md`.
    const COMPANY: &str = r#"
version: 2
default: allow
groups:
  staff: [team:engineering, team:support]
allow:
  - who: role:admin
    can: [sign_in, admin]
    to: ["service:*"]
  - who: group:staff
    can: [sign_in]
    to: [service:pages]
  - who: group:staff
    can: [read]
    to: ["page:handbook/*"]
deny:
  - who: "person:*"
    except: [role:admin]
    can: [sign_in]
    to: [service:hub]
    why: The hub holds every Claude sign-in
owners:
  "page:handbook/*": team:support
  "page:notes-c/*": person:c
"#;

    fn acme<'a>(f: &'a Fleet) -> Scope<'a> {
        Scope::new(f, f.tenant("acme").unwrap())
    }

    #[test]
    fn people_get_what_the_company_policy_says() {
        let f = crate::directory::tests::example();
        let p = Compiled::parse(COMPANY).unwrap();
        let s = Some(acme(&f));
        let ok = |who: &str, can: &str, to: &str| p.decide_in(s, who, can, to, false).unwrap().allowed;
        // C (admin, platform under engineering) and D (member, support).
        assert!(ok("person:c", "sign_in", "service:hub"));
        assert!(ok("person:c", "admin", "service:signin"));
        assert!(!ok("person:d", "sign_in", "service:hub"), "the hub is for admins");
        assert!(ok("person:d", "sign_in", "service:pages"));
        assert!(ok("person:c", "sign_in", "service:pages"), "platform is in engineering, which is staff");
        assert!(ok("person:d", "read", "page:handbook/start"));
        assert!(!ok("person:d", "admin", "service:signin"));
        // Their own things, and their teams', by default; nobody else's, whatever `default: allow` says for agents.
        assert!(ok("person:c", "write", "page:notes-c/today"));
        assert!(!ok("person:d", "read", "page:notes-c/today"));
        assert!(!ok("person:d", "write", "page:handbook/start"), "a team's members read its things by default");
    }

    #[test]
    fn admins_sign_in_to_services_by_default_but_not_into_peoples_data() {
        let f = crate::directory::tests::example();
        let p = Compiled::parse("version: 2\ndefault: allow\n").unwrap();
        let s = Some(acme(&f));
        let ok = |who: &str, can: &str, to: &str| p.decide_in(s, who, can, to, false).unwrap().allowed;
        assert!(ok("person:a", "sign_in", "service:hub"), "A is an admin of Acme");
        assert!(ok("person:a", "admin", "service:signin"));
        assert!(!ok("person:d", "sign_in", "service:hub"), "D is a member: nothing until a rule says");
        assert!(!ok("person:a", "admin", "service:quietdeck/d/inbox"), "an admin doesn't open someone's data");
        assert!(!ok("person:a", "read", "service:quietdeck/d/inbox"));
        // A deny still wins, and default_people: deny takes it away.
        let deny = Compiled::parse(
            "version: 2\ndefault: allow\ndeny:\n  - { who: \"person:*\", can: sign_in, to: service:hub }\n",
        )
        .unwrap();
        assert!(!deny.decide_in(s, "person:a", "sign_in", "service:hub", false).unwrap().allowed);
        let none = Compiled::parse("version: 2\ndefault: allow\ndefault_people: deny\n").unwrap();
        assert!(!none.decide_in(s, "person:a", "sign_in", "service:hub", false).unwrap().allowed);
    }

    /// sc-10256: a team's agent writing into a person's own session is outside data there; the other way round, and
    /// between a person's own sessions, it isn't.
    #[test]
    fn a_teams_session_writes_into_a_persons_own_as_outside_data() {
        let f = crate::directory::tests::example();
        let s = Some(acme(&f));
        let p = Compiled::parse("version: 2\ndefault: allow\n").unwrap();
        // build-vm is engineering's, laptop is A's (in engineering), c-vm is C's.
        assert!(p.team_to_person(s, "app@build-vm", "work@laptop"));
        assert!(p.team_to_person(s, "app@build-vm", "work@c-vm"));
        assert!(!p.team_to_person(s, "work@laptop", "app@build-vm"), "into the team's: the team's own words");
        assert!(!p.team_to_person(s, "work@laptop", "other@laptop"));
        assert!(!p.team_to_person(s, "app@build-vm", "person:a"), "a message to the person themselves");
        assert!(!p.team_to_person(None, "app@build-vm", "work@laptop"));
    }

    /// sc-10253: once a tenant has more than one person, what's on a machine nobody owns is the admins' alone: a
    /// member's agent (or a team's) can't reach it, and her agent's requests about it go to the admins, never to her.
    #[test]
    fn a_machine_nobody_owns_is_out_of_a_members_agents_reach() {
        let mut f = crate::directory::tests::example();
        f.set_node_owner("t_acme", "d-mac", Some(crate::people::Owner::Person("p_d".into())));
        let acme_t = f.tenants.iter_mut().find(|t| t.slug == "acme").unwrap();
        acme_t.agents.extend(["*@d-mac".to_string(), "*@laptop".to_string()]);
        let s = Some(acme(&f));
        // D's and A's agents are acme's: what's below is the reach's doing, not a stranger's or nobody's.
        for who in ["work@d-mac", "work@laptop"] {
            assert!(f.tenant("acme").unwrap().is_member(&f, who), "{who}");
        }
        let p = Compiled::parse("version: 2\ndefault: allow\n").unwrap();
        let ok = |who: &str, can: &str, to: &str| p.decide_in(s, who, can, to, false).unwrap().allowed;
        // web has no owner. D is a member, A an admin.
        assert!(!ok("work@d-mac", "read", "s1@web"), "a member's agent");
        assert!(!ok("work@d-mac", "message", "s1@web"));
        assert!(ok("work@laptop", "read", "s1@web"), "an admin's agent");
        assert!(ok("x@web", "read", "s2@web"), "nobody's agents among themselves");
        assert!(!ok("app@build-vm", "read", "s1@web"), "a team's agent: anyone in the team steers it");
        // Nobody's things that aren't on a machine stay everyone's, but a channel is the admins' (sc-10255).
        assert!(!ok("work@d-mac", "subscribe", "channel:ci"));
        assert!(ok("work@laptop", "subscribe", "channel:ci"));
        // A space or a service path that names its owner but names nobody: the admins' (sc-10302). `personal` is no
        // one's handle, so it's someone's, unsaid.
        for t in ["page:personal/notes.md", "app:personal/budget", "service:mail/Not_A_Slug/inbox"] {
            assert!(!ok("work@d-mac", "read", t), "{t}");
            assert!(!ok("work@d-mac", "write", t), "{t}");
            assert!(!ok("app@build-vm", "read", t), "a team's agent: {t}");
            assert!(ok("work@laptop", "read", t), "{t}");
        }
        assert!(ok("work@d-mac", "write", "page:d/notes.md"), "her own space");
        // `owners:` gives a space its owner, whose agents reach it again.
        let given = Compiled::parse("version: 2\ndefault: allow\nowners:\n  \"page:family/*\": person:d\n").unwrap();
        assert!(given.decide_in(s, "work@d-mac", "write", "page:family/list.md", false).unwrap().allowed);
        assert!(ok("work@d-mac", "use_tool", "service:leases/build/1"));
        // Approvals about nobody's things: an admin's own agent's go to the admin, a member's to the admins.
        assert_eq!(p.approvers_in(s, ("work@laptop", "read", "s1@web"), false).as_deref(), Some("person:a"));
        assert_eq!(p.approvers_in(s, ("work@d-mac", "read", "s1@web"), false), None);
        assert_eq!(p.approvers_in(s, ("work@d-mac", "read", "s1@web"), true), None, "sensitive: the admins");
        let named = Compiled::parse(
            "version: 2\ndefault: allow\nask:\n  - { who: \"*\", can: read, to: \"*@web\", for: 1h, approvers: owner }\n",
        )
        .unwrap();
        assert_eq!(named.approvers_in(s, ("work@d-mac", "read", "s1@web"), false), None, "approvers: owner");
        // A plane of one person: its person decides, as before.
        let mut one = crate::directory::tests::example();
        one.tenants.iter_mut().find(|t| t.slug == "acme").unwrap().people.retain(|h, _| h == "d");
        one.set_node_owner("t_acme", "d-mac", Some(crate::people::Owner::Person("p_d".into())));
        one.tenants.iter_mut().find(|t| t.slug == "acme").unwrap().agents.push("*@d-mac".into());
        let s1 = Some(acme(&one));
        assert!(p.decide_in(s1, "work@d-mac", "read", "s1@web", false).unwrap().allowed);
        assert_eq!(p.approvers_in(s1, ("work@d-mac", "read", "s1@web"), false).as_deref(), Some("person:d"));
        assert!(p.decide_in(s1, "work@d-mac", "read", "page:personal/notes.md", false).unwrap().allowed);
    }

    #[test]
    fn a_teams_members_chat_in_and_start_sessions_on_its_machine_by_default() {
        let f = crate::directory::tests::example();
        let s = Some(acme(&f));
        let p = Compiled::parse("version: 2\ndefault: allow\n").unwrap();
        let ok = |p: &Compiled, who: &str, can: &str, to: &str| p.decide_in(s, who, can, to, false).unwrap().allowed;
        // build-vm is engineering's; A is in engineering, D isn't.
        for can in ["read", "attach", "start"] {
            let to = if can == "start" { "-@build-vm" } else { "app@build-vm" };
            assert!(ok(&p, "person:a", can, to), "{can}");
            assert!(!ok(&p, "person:d", can, to), "{can}: not D's team");
        }
        assert!(!ok(&p, "person:a", "close", "app@build-vm"), "closing one is still a rule's to give");
        let deny = Compiled::parse(
            "version: 2\ndefault: allow\ndeny:\n  - { who: \"person:a\", can: attach, to: \"*@build-vm\" }\n",
        )
        .unwrap();
        assert!(!ok(&deny, "person:a", "attach", "app@build-vm"), "a deny takes it away");
        let none = Compiled::parse("version: 2\ndefault: allow\ndefault_people: deny\n").unwrap();
        assert!(!ok(&none, "person:a", "attach", "app@build-vm"));
    }

    #[test]
    fn everyone_signs_in_to_the_phone_app_by_default() {
        let f = crate::directory::tests::example();
        let s = Some(acme(&f));
        let p = Compiled::parse("version: 2\ndefault: allow\n").unwrap();
        let ok = |p: &Compiled, who: &str, to: &str| p.decide_in(s, who, "sign_in", to, false).unwrap().allowed;
        assert!(ok(&p, "person:d", PHONE_APP), "D is a member: the phone app all the same");
        assert!(!ok(&p, "person:d", "service:mobile-admin"), "only that one client");
        assert!(!p.decide_in(s, "person:d", "admin", PHONE_APP, false).unwrap().allowed, "signing in, nothing more");
        let deny = Compiled::parse(&format!(
            "version: 2\ndefault: allow\ndeny:\n  - {{ who: \"person:d\", can: sign_in, to: {PHONE_APP} }}\n"
        ))
        .unwrap();
        assert!(!ok(&deny, "person:d", PHONE_APP), "a deny takes it away");
        let none = Compiled::parse("version: 2\ndefault: allow\ndefault_people: deny\n").unwrap();
        assert!(!ok(&none, "person:d", PHONE_APP));
    }

    /// Someone who never signs in gets only what rules give them by name: not the defaults for people, nor role or
    /// team rules.
    #[test]
    fn someone_who_never_signs_in_gets_only_what_names_them() {
        let mut f = crate::directory::tests::example();
        let acme = f.tenants.iter_mut().find(|t| t.slug == "acme").unwrap();
        let rig =
            crate::directory::Person { id: "p_rig".into(), role: crate::people::AUTOMATION.into(), teams: vec![] };
        acme.people.insert("rig".into(), rig);
        acme.handles.insert("p_rig".into(), "rig".into());
        let s = Some(acme_scope(&f));
        let all = Compiled::parse("version: 2\ndefault: allow\ndefault_people: allow\n").unwrap();
        assert!(all.decide_in(s, "person:d", "attach", "review@laptop", false).unwrap().allowed);
        assert!(!all.decide_in(s, "person:rig", "attach", "review@laptop", false).unwrap().allowed);
        let named = Compiled::parse(
            "version: 2\ndefault: allow\nallow:\n  - { who: \"person:rig\", can: attach, to: \"say-rig-*@laptop\" }\n  - { who: role:member, can: attach }\n",
        )
        .unwrap();
        assert!(named.decide_in(s, "person:rig", "attach", "say-rig-1@laptop", false).unwrap().allowed);
        assert!(!named.decide_in(s, "person:rig", "attach", "review@laptop", false).unwrap().allowed, "not a member");
    }

    fn acme_scope<'a>(f: &'a Fleet) -> Scope<'a> {
        Scope::new(f, f.tenant("acme").unwrap())
    }

    #[test]
    fn membership_comes_before_any_rule() {
        let f = crate::directory::tests::example();
        let p = Compiled::parse("version: 2\ndefault: allow\ndefault_people: allow\n").unwrap();
        let s = Some(acme(&f));
        let d = p.decide_in(s, "person:b", "sign_in", "service:pages", false).unwrap();
        assert!(!d.allowed);
        assert_eq!(d.because, ["person:b isn't a member of acme"]);
        let d = p.decide_in(s, "recipes@laptop", "read", "service:quietdeck/a/inbox", false).unwrap();
        assert_eq!(d.because, ["recipes@laptop isn't a member of acme"]);
        // Between agents, a non-member is an outside agent, for the rules to decide.
        assert!(p.decide_in(s, "recipes@laptop", "message", "billing@laptop", false).unwrap().allowed);
        let own = Compiled::parse(
            "version: 2\ndefault: allow\ndeny:\n  - { who: outside, can: message }\n  - { who: \"*\", can: message, to: outside }\n",
        )
        .unwrap();
        assert!(!own.decide_in(s, "recipes@laptop", "message", "billing@laptop", false).unwrap().allowed);
        assert!(!own.decide_in(s, "billing@laptop", "message", "recipes@laptop", false).unwrap().allowed);
        assert!(own.decide_in(s, "billing@laptop", "message", "x@build-vm", false).unwrap().allowed);
    }

    #[test]
    fn a_service_from_another_tenant_is_outside() {
        let mut f = crate::directory::tests::example();
        f.tenants.iter_mut().find(|t| t.slug == "acme").unwrap().services.push("service:deck".into());
        let p = Compiled::parse("version: 2\ndefault: allow\ndeny:\n  - { who: outside, can: message }\n").unwrap();
        let home = Some(Scope::new(&f, f.tenant("home").unwrap()));
        let d = p.decide_in(home, "service:deck", "message", "recipes@laptop", false).unwrap();
        assert!(!d.allowed, "Acme's service is outside Home");
        assert!(p.decide_in(Some(acme(&f)), "service:deck", "message", "billing@laptop", false).unwrap().allowed);
        assert!(!p.decide_in(Some(acme(&f)), "service:other", "message", "billing@laptop", false).unwrap().allowed);
    }

    #[test]
    fn agents_elsewhere_can_be_refused() {
        let f = crate::directory::tests::example();
        let p = Compiled::parse("version: 2\ndefault: allow\nagents_elsewhere: deny\n").unwrap();
        let s = Some(acme(&f));
        let d = p.decide_in(s, "finances@laptop", "read", "channel:ledger", false).unwrap();
        assert!(!d.allowed);
        assert!(d.because[0].contains("agents_elsewhere: deny"), "{:?}", d.because);
        assert!(!p.decide_in(s, "billing@laptop", "message", "finances@laptop", false).unwrap().allowed);
        assert!(p.decide_in(s, "billing@laptop", "message", "x@build-vm", false).unwrap().allowed);
    }

    #[test]
    fn a_bare_star_never_means_people() {
        let f = crate::directory::tests::example();
        let s = Some(acme(&f));
        let p = Compiled::parse(
            "version: 2\ndefault: deny\ndefault_people: deny\nallow:\n  - { who: \"*\", can: read, to: \"*\" }\n",
        )
        .unwrap();
        assert!(p.decide_in(s, "billing@laptop", "read", "page:x/y", false).unwrap().allowed);
        assert!(!p.decide_in(s, "person:a", "read", "page:x/y", false).unwrap().allowed);
        // An ask for `*` doesn't stop people either.
        assert_eq!(
            Compiled::parse("version: 2\ndefault: allow\n").unwrap().ask_for_in(
                s,
                "person:a",
                "admin",
                "service:signin"
            ),
            None
        );
    }

    #[test]
    fn owners_and_owner_scoped_rules() {
        let f = crate::directory::tests::example();
        let s = Some(acme(&f));
        let p = Compiled::parse(
            "version: 2\ndefault: deny\nallow:\n  - { who: \"*\", can: read, to: [owner] }\n  - { who: owned-by:person:c, can: message, to: owned-by:team:engineering }\n",
        )
        .unwrap();
        assert_eq!(p.owner_of(s, "billing@laptop"), "person:a");
        assert_eq!(p.owner_of(s, "service:quietdeck/a/inbox"), "person:a");
        assert_eq!(p.owner_of(s, "service:quietdeck/team:support/inbox"), "team:support");
        assert_eq!(p.owner_of(s, "tool:shell@build-vm"), "team:engineering");
        // An agent reads its person's things, and nobody else's.
        assert!(p.decide_in(s, "billing@laptop", "read", "service:quietdeck/a/inbox", false).unwrap().allowed);
        assert!(!p.decide_in(s, "billing@laptop", "read", "service:quietdeck/c/inbox", false).unwrap().allowed);
        assert!(p.decide_in(s, "x@c-vm", "message", "y@build-vm", false).unwrap().allowed);
        assert!(!p.decide_in(s, "billing@laptop", "message", "y@build-vm", false).unwrap().allowed);
    }

    #[test]
    fn agent_cases_can_name_their_nodes_owner() {
        let p = Compiled::parse(
            "version: 2\ndefault: allow\nowners:\n  \"page:nathan/*\": person:nathan\nonly:\n  - { who: \"*\", can: share, to: [owner] }\n",
        )
        .unwrap();
        let cases: Vec<Case> = yaml_serde::from_str(
            "- { from: mine@mac, owner: person:nathan, can: share, to: page:nathan/x, expect: allow }\n- { from: theirs@vm, owner: person:david, can: share, to: page:nathan/x, expect: deny }\n- { from: ci@shared, owner: team:docspring, can: share, to: page:nathan/x, expect: deny }\n",
        )
        .unwrap();
        let failures = run_cases(&p, &cases, None).unwrap();
        assert!(failures.is_empty(), "{failures:?}");
    }

    #[test]
    fn people_channel_cases_decide_as_the_control_plane_does() {
        // Under default: allow, only the plugin a rule names may hear channel:people: not an agent, not a plugin
        // allowed by the default or a pattern. No deny rule is needed for the test to agree with the live check.
        let p = Compiled::parse(
            "version: 2\ndefault: allow\nallow:\n  - {who: plugin:slack@hub, can: subscribe, to: channel:people}\n  - {who: \"plugin:*@hub\", can: subscribe, to: channel:alerts}\n",
        )
        .unwrap();
        let cases: Vec<Case> = yaml_serde::from_str(
            "- { from: plugin:slack@hub, can: subscribe, to: channel:people, expect: allow }\n- { from: ci@node, can: subscribe, to: channel:people, expect: deny }\n- { from: plugin:matrix@hub, can: subscribe, to: channel:people, expect: deny }\n- { from: ci@node, can: subscribe, to: channel:alerts, expect: allow }\n",
        )
        .unwrap();
        assert_eq!(run_cases(&p, &cases, None).unwrap(), Vec::<String>::new());
        let wrong: Vec<Case> =
            yaml_serde::from_str("- { from: ci@node, can: subscribe, to: channel:people, expect: allow }\n").unwrap();
        let failures = run_cases(&p, &wrong, None).unwrap();
        assert_eq!(failures.len(), 1);
        assert!(failures[0].contains("got deny because only a plugin an allow rule names exactly"), "{failures:?}");
        // channel:security (sc-8997) the same: only the mail plugin a rule names, never an agent or a default.
        let p = Compiled::parse(
            "version: 2\ndefault: allow\nallow:\n  - {who: plugin:mail@hub, can: subscribe, to: channel:security}\n",
        )
        .unwrap();
        let cases: Vec<Case> = yaml_serde::from_str(
            "- { from: plugin:mail@hub, can: subscribe, to: channel:security, expect: allow }\n- { from: ci@node, can: subscribe, to: channel:security, expect: deny }\n- { from: plugin:slack@hub, can: subscribe, to: channel:security, expect: deny }\n",
        )
        .unwrap();
        assert_eq!(run_cases(&p, &cases, None).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn people_cases_say_their_role_and_teams() {
        let cases: Vec<Case> = yaml_serde::from_str(
            "- { from: person:sam, can: sign_in, to: service:hub, expect: deny }\n- { from: person:sam, role: admin, can: sign_in, to: service:hub, expect: allow }\n- { from: person:sam, teams: [support], can: read, to: page:handbook/start, expect: allow }\n- { from: person:sam, can: read, to: page:handbook/start, expect: deny }\n",
        )
        .unwrap();
        let failures = run_cases(&Compiled::parse(COMPANY).unwrap(), &cases, None).unwrap();
        assert!(failures.is_empty(), "{failures:?}");
    }

    #[test]
    fn new_verbs_ask_by_default_and_pages_are_approved_per_space() {
        let p = Compiled::parse("version: 2\ndefault: allow\n").unwrap();
        assert_eq!(p.ask_for("a@x", "write", "page:family/notes.md"), Some(30 * 86_400_000));
        assert_eq!(p.ask_for("a@x", "admin", "service:grafana"), Some(30 * 86_400_000));
        assert_eq!(p.ask_for("a@x", "sign_in", "service:grafana"), None);
        assert_eq!(p.ask_for("a@x", "read", "page:family/notes.md"), None);
        assert_eq!(approval_target("page:family/2026/notes.md"), "page:family/*");
        assert_eq!(approval_target("tool:browser@laptop"), "tool:browser@laptop");
    }

    #[test]
    fn bad_people_terms_are_refused() {
        let bad =
            |extra: &str| Compiled::parse(&format!("version: 2\ndefault: allow\n{extra}")).err().unwrap().to_string();
        assert!(bad("allow:\n  - { who: role:owner, can: read }\n").contains("roles are admin and member"));
        assert!(bad("allow:\n  - { who: owner, can: read }\n").contains("use it in `to`"));
        assert!(bad("allow:\n  - { who: \"person:A@x\", can: read }\n").contains("isn't"));
        assert!(bad("default_people: some\n").contains("default_people"));
        assert!(bad("owners:\n  \"page:x/*\": david\n").contains("isn't person:<handle>"));
    }

    #[test]
    fn a_grant_with_an_expiry_lapses() {
        let p = Compiled::parse(
            "version: 2\ndefault: deny\nallow:\n  - { who: \"*@ops\", can: use_tool, to: \"tool:db@*\", until: 2026-12-01 }\n  - { who: \"*@ops\", can: message, until: \"2026-11-30T12:00:00+13:00\" }\n",
        )
        .unwrap();
        let dec1 = parse_until("2026-12-01").unwrap();
        let at = |t: i64, verb: &str, to: &str| p.decide_at(None, ("a@ops", verb, to), false, t).unwrap().allowed;
        assert!(at(dec1 - 1, "use_tool", "tool:db@server"));
        assert!(!at(dec1, "use_tool", "tool:db@server"), "it ends at the start of that day, UTC");
        let noon = parse_until("2026-11-29T23:00:00Z").unwrap();
        assert!(at(noon - 1, "message", "b@x"));
        assert!(!at(noon, "message", "b@x"), "the offset is honoured");
        // A deny with an expiry stops refusing.
        let d = Compiled::parse(
            "version: 2\ndefault: allow\ndeny:\n  - { who: \"*@new\", can: message, until: 2026-12-01 }\n",
        )
        .unwrap();
        assert!(!d.decide_at(None, ("a@new", "message", "b@x"), false, dec1 - 1).unwrap().allowed);
        assert!(d.decide_at(None, ("a@new", "message", "b@x"), false, dec1).unwrap().allowed);
        assert!(
            Compiled::parse("version: 2\ndefault: allow\nallow:\n  - { who: \"*\", can: read, until: soon }\n")
                .is_err()
        );
    }

    #[test]
    fn roles_say_how_they_are_activated() {
        let p = Compiled::parse(
            "version: 2\ndefault: allow\nroles:\n  admin: { who: \"*@admin\", activation: window, longest: 12h, asked_by: \"*@laptop\" }\n  everyday: { who: \"*@laptop\" }\n",
        )
        .unwrap();
        assert_eq!(p.window_roles("ops@admin"), ["admin"]);
        assert_eq!(p.window_roles("-@admin"), ["admin"]);
        assert!(p.window_roles("x@laptop").is_empty(), "everyday is always on");
        assert!(p.window_roles("person:admin").is_empty());
        assert_eq!(p.file.roles["admin"].longest_ms(), 12 * 3_600_000);
        assert_eq!(p.file.roles["everyday"].longest_ms(), 86_400_000);
        assert!(p.may_ask_window("admin", "ops@admin"));
        assert!(p.may_ask_window("admin", "planning@laptop"));
        assert!(!p.may_ask_window("admin", "inbox@triage"));
        assert!(!p.may_ask_window("nope", "ops@admin"));
        let bad =
            |extra: &str| Compiled::parse(&format!("version: 2\ndefault: allow\n{extra}")).err().unwrap().to_string();
        assert!(bad("roles:\n  admin: { who: \"person:a\", activation: window }\n").contains("agent pattern"));
        assert!(bad("roles:\n  admin: { who: \"*@admin\", activation: sometimes }\n").contains("always or window"));
        assert!(bad("roles:\n  Admin: { who: \"*@admin\" }\n").contains("role's name"));
        assert!(bad("roles:\n  admin: { who: \"*@admin\", longest: forever }\n").contains("isn't like"));
    }

    #[test]
    fn cases_check_a_policy() {
        let cases: Vec<Case> = yaml_serde::from_str(
            "- { from: x@scraper, can: message, to: billing@laptop, expect: deny }\n- { from: x@scraper, can: message, to: research@laptop, expect: deny }\n",
        )
        .unwrap();
        let failures = run_cases(&policy(), &cases, None).unwrap();
        assert_eq!(failures.len(), 1);
        assert!(failures[0].starts_with("x@scraper message research@laptop: expected deny, got allow"));
    }

    #[test]
    fn hosts_take_connect_and_ask_by_default() {
        assert!(valid_host_target("api.github.com"));
        assert!(valid_host_target("api.github.com:8443"));
        assert!(valid_host_target("1.2.3.4:22"));
        assert!(valid_host_target("[2001:db8::1]:443"));
        assert!(valid_host_target("2001:db8::1"));
        assert!(!valid_host_target("API.github.com"), "names are lower case");
        assert!(!valid_host_target("a..b"));
        assert!(!valid_host_target("example.com:0"));
        assert!(!valid_host_target("example.com:http"));
        assert!(!valid_host_target("-bad.com"));
        assert!(!valid_host_target(""));
        let p = Compiled::parse("version: 2\ndefault: allow\n").unwrap();
        assert_eq!(p.ask_for("-@triage", "connect", "host:example.com"), Some(30 * 86_400_000));
        let p = Compiled::parse(
            "version: 2\ndefault: allow\nask: []\ndeny:\n  - { who: \"-@triage\", can: connect, to: \"host:*.pastebin.com\" }\n",
        )
        .unwrap();
        assert!(!p.decide("-@triage", "connect", "host:www.pastebin.com", false).unwrap().allowed);
        assert!(p.decide("-@triage", "connect", "host:api.github.com", false).unwrap().allowed);
        assert!(p.decide("-@laptop", "connect", "host:www.pastebin.com", false).unwrap().allowed);
    }

    /// A company's plane with two people (Nathan and David), their team, and nodes owned by each, by the team, by the
    /// tenant, and by nobody.
    pub(super) fn company(people: &[&str]) -> (Fleet, crate::directory::Tenant) {
        use crate::people::Owner;
        let mut t = crate::directory::Tenant { id: "co".into(), slug: "co".into(), ..Default::default() };
        t.agents.push("*".into());
        t.teams.insert("eng".into(), None);
        for h in people {
            let id = format!("p_{h}");
            t.people.insert(
                h.to_string(),
                crate::directory::Person { id: id.clone(), role: "member".into(), teams: vec!["eng".into()] },
            );
            t.handles.insert(id, h.to_string());
        }
        let mut fleet = Fleet::default();
        fleet.set_node_owner("co", "nmac", Some(Owner::Person("p_nathan".into())));
        fleet.set_node_owner("co", "dmac", Some(Owner::Person("p_david".into())));
        fleet.set_node_owner("co", "shared", Some(Owner::Team { tenant: "co".into(), team: "eng".into() }));
        fleet.set_node_owner("co", "svc", Some(Owner::Tenant("co".into())));
        (fleet, t)
    }

    /// sc-9040: under the built-in `default: allow`, an agent reaches what its node's owner reaches. On a plane with
    /// two people, neither's agents can list, read, message, attach to, start in or use the tools of the other's
    /// sessions; the team's shared agents message members but never read or attach to them; the tenant's own service
    /// nodes reach everything; nodes nobody owns reach only what nobody owns. With one person, nothing changes.
    #[test]
    fn a_secret_goes_to_a_persons_own_and_team_nodes_by_default() {
        let p = Compiled::parse("version: 2\ndefault: allow\nask: []\n").unwrap();
        let (fleet, tenant) = company(&["nathan", "david"]);
        let scope = Some(Scope::new(&fleet, &tenant));
        let ok = |who: &str, target: &str| p.decide_in(scope, who, "put_secret", target, false).unwrap().allowed;
        // A person: their own nodes and their team's, never someone else's.
        assert!(ok("person:nathan", "secret:openai@nmac"));
        assert!(ok("person:nathan", "secret:openai@shared"), "a team's node, for its members");
        assert!(ok("person:david", "secret:openai@shared"));
        assert!(!ok("person:david", "secret:openai@nmac"), "not another person's node");
        // Agents: their owner's nodes, and the team's only by a rule.
        assert!(ok("-@nmac", "secret:k@nmac") && ok("api@nmac", "secret:k@nmac"));
        assert!(!ok("api@dmac", "secret:k@nmac"), "another person's agent");
        assert!(!ok("api@nmac", "secret:k@shared"), "a team's node takes a rule for agents");
        // Asked by default for agents (the first put to a node), like sync.
        let d = Compiled::parse("version: 2\ndefault: allow\n").unwrap();
        assert!(d.ask_for("api@nmac", "put_secret", "secret:k@nmac").is_some());
        // A session that reads untrusted input never puts one, not even on its own node.
        let u = Compiled::parse("version: 2\ndefault: allow\nask: []\nuntrusted: [\"*@nmac\"]\n").unwrap();
        let d = u.decide_in(scope, "-@nmac", "put_secret", "secret:k@nmac", false).unwrap();
        assert!(!d.allowed && d.because.iter().any(|b| b.contains("put_secret")), "{:?}", d.because);
    }

    #[test]
    fn an_agent_reaches_what_its_owner_reaches() {
        let p = Compiled::parse("version: 2\ndefault: allow\nask: []\nowners:\n  \"page:david/*\": person:david\n")
            .unwrap();
        let (fleet, tenant) = company(&["nathan", "david"]);
        let scope = Some(Scope::new(&fleet, &tenant));
        let ok = |who: &str, verb: &str, target: &str| p.decide_in(scope, who, verb, target, false).unwrap().allowed;
        // Each person's agents: their own node, fully.
        for verb in ["read", "message", "attach", "start", "close"] {
            assert!(ok("api@nmac", verb, "web@nmac"), "own node: {verb}");
            assert!(ok("-@nmac", verb, "web@nmac"), "the node itself (fleet view): {verb}");
        }
        // Never the other person's: not the fleet view's names, nor anything else.
        for verb in ["read", "message", "attach", "start", "close", "interrupt", "answer", "command"] {
            assert!(!ok("api@nmac", verb, "notes@dmac"), "Nathan's agent, David's session: {verb}");
            assert!(!ok("-@dmac", verb, "web@nmac"), "David's node, Nathan's session: {verb}");
        }
        assert!(!ok("api@nmac", "use_tool", "tool:browser@dmac"), "nor the other's browser");
        assert!(!ok("api@dmac", "use_tool", "tool:browser@nmac"));
        assert!(ok("api@nmac", "use_tool", "tool:browser@nmac"), "but their own");
        // The team's shared node: members' agents read and message it, and no more.
        assert!(ok("api@nmac", "read", "ci@shared"));
        assert!(ok("api@dmac", "message", "ci@shared"));
        assert!(!ok("api@nmac", "attach", "ci@shared"), "attaching to a team's session is for a rule to allow");
        // The team's agents message members' sessions (CI telling whoever pushed), by a rule of its own.
        let d = p.decide_in(scope, "ci@shared", "message", "api@nmac", false).unwrap();
        assert!(d.allowed);
        assert!(d.because.iter().any(|b| b.starts_with("default_team_message")), "{:?}", d.because);
        for verb in ["read", "attach", "start", "close"] {
            assert!(!ok("ci@shared", verb, "api@nmac"), "a team agent never {verb}s a member's session");
        }
        // The tenant's services reach everything; nodes nobody owns, only what nobody owns.
        assert!(ok("plugin:ai-auth@svc", "sync", "sync:ai-auth/main@nmac"));
        assert!(ok("plugin:pages@svc", "read", "page:david/notes"));
        assert!(!ok("api@nmac", "read", "page:david/notes"), "another person's pages, as for people");
        assert!(ok("api@dmac", "read", "page:david/notes"));
        assert!(ok("-@bare", "read", "x@bare"));
        assert!(
            ok("-@bare", "subscribe", "channel:ci"),
            "a channel nobody owns, from a machine nobody owns (sc-10305)"
        );
        assert!(!ok("-@bare", "read", "web@nmac"), "an ownerless node on a control plane with two people");
        // Messages to people always pass (mentions, notices).
        assert!(ok("api@dmac", "message", "person:nathan"));
        // `acl explain` names the rule that refused it.
        let d = p.decide_in(scope, "api@nmac", "read", "notes@dmac", false).unwrap();
        assert!(d.unmatched, "a share can still open it");

        // One person: their nodes and ownerless nodes reach each other as before.
        let (fleet, tenant) = company(&["nathan"]);
        let scope = Some(Scope::new(&fleet, &tenant));
        assert!(p.decide_in(scope, "-@bare", "read", "web@nmac", false).unwrap().allowed);
        assert!(p.decide_in(scope, "api@nmac", "attach", "x@bare", false).unwrap().allowed);
        // And outside a tenant (offline `acl`), as before.
        assert!(p.decide("api@nmac", "read", "notes@dmac", false).unwrap().allowed);
    }

    /// sc-9040 review: what the tenant itself owns (its services' nodes) is shared, never taken over. Another person's
    /// agent, or an ownerless node's, may read, message, and use its tools and commands, but never start, attach to,
    /// steer, answer for or close its sessions; the tenant's own agents and its services may, and so may an explicit
    /// rule. With one person, nothing changes.
    #[test]
    fn the_tenants_nodes_are_shared_not_taken_over() {
        let p = Compiled::parse(BUILTIN).unwrap();
        let (fleet, mut tenant) = company(&["nathan", "david"]);
        tenant.services.push("service:deck".into());
        let scope = Some(Scope::new(&fleet, &tenant));
        let ok = |who: &str, verb: &str, target: &str| p.decide_in(scope, who, verb, target, false).unwrap().allowed;
        for who in ["api@nmac", "-@bare"] {
            assert!(ok(who, "read", "hub@svc"), "{who}: read");
            assert!(ok(who, "message", "hub@svc"), "{who}: message (delivered as outside data)");
            assert!(p.outside_to_tenant(scope, who, "hub@svc"), "{who}");
            assert!(ok(who, "use_tool", "tool:browser@svc"), "{who}: use_tool");
            // Each call and each run has the tenant's reach: a rule says who.
            assert!(!ok(who, "call", "tool:browser@svc"), "{who}: call");
            assert!(!ok(who, "run", "command:deploy@svc"), "{who}: run");
            for verb in ["start", "attach", "command", "close", "interrupt", "answer", "sync"] {
                assert!(!ok(who, verb, "hub@svc"), "{who} may not {verb} the tenant's session");
            }
        }
        // The tenant's own agents and services aren't outside data, and neither is a message to a plugin.
        assert!(!p.outside_to_tenant(scope, "plugin:pages@svc", "hub@svc"));
        assert!(!p.outside_to_tenant(scope, "service:deck", "hub@svc"));
        assert!(!p.outside_to_tenant(scope, "api@nmac", "plugin:leases@svc"));
        assert!(!p.outside_to_tenant(scope, "api@nmac", "web@nmac"));
        // A rule opens a command or a tool.
        let runs = Compiled::parse(
            "version: 2\ndefault: allow\nallow:\n  - { who: \"*@nmac\", can: [run, call], to: [\"command:deploy@svc\", \"tool:browser@svc\"] }\n",
        )
        .unwrap();
        assert!(runs.decide_in(scope, "api@nmac", "run", "command:deploy@svc", false).unwrap().allowed);
        assert!(runs.decide_in(scope, "api@nmac", "call", "tool:browser@svc", false).unwrap().allowed);
        assert!(!runs.decide_in(scope, "api@dmac", "run", "command:deploy@svc", false).unwrap().allowed);
        // The tenant's own syncs out to people's nodes (the AI auth hub, a secrets source) are its own reach.
        assert!(ok("plugin:ai-auth@svc", "sync", "sync:ai-auth/main@nmac"));
        assert!(ok("-@svc", "sync", "sync:secrets/main@dmac"));
        // The tenant's own agents and its services: everything.
        assert!(ok("plugin:pages@svc", "attach", "hub@svc"));
        assert!(ok("service:deck", "attach", "hub@svc"));
        assert!(ok("service:deck", "attach", "api@nmac"));
        // A service that isn't this tenant's is no part of its infrastructure.
        assert!(!ok("service:stranger", "attach", "hub@svc"));
        assert!(!ok("service:stranger", "attach", "api@nmac"));
        // An explicit rule still opens it.
        let open =
            Compiled::parse("version: 2\ndefault: allow\nallow:\n  - { who: api@nmac, can: attach, to: hub@svc }\n")
                .unwrap();
        assert!(open.decide_in(scope, "api@nmac", "attach", "hub@svc", false).unwrap().allowed);
        assert!(!open.decide_in(scope, "api@dmac", "attach", "hub@svc", false).unwrap().allowed);
        // One person: as before.
        let (fleet, tenant) = company(&["nathan"]);
        let scope = Some(Scope::new(&fleet, &tenant));
        for verb in ["start", "attach", "command", "close", "run", "call"] {
            assert!(p.decide_in(scope, "api@nmac", verb, "hub@svc", false).unwrap().allowed, "{verb}");
        }
        assert!(!p.outside_to_tenant(scope, "api@nmac", "hub@svc"));
    }

    /// Two tenants, each with a company plane's people: `co` (Nathan and David) and `other`.
    fn two_tenants(co_people: &[&str]) -> Fleet {
        use crate::people::Owner;
        let (mut fleet, co) = company(co_people);
        let mut other = crate::directory::Tenant { id: "other".into(), slug: "other".into(), ..Default::default() };
        other.agents.push("*".into());
        other.teams.insert("ops".into(), None);
        other.people.insert(
            "olga".into(),
            crate::directory::Person { id: "p_olga".into(), role: "member".into(), teams: vec!["ops".into()] },
        );
        other.handles.insert("p_olga".into(), "olga".into());
        fleet.set_node_owner("other", "oteam", Some(Owner::Team { tenant: "other".into(), team: "ops".into() }));
        fleet.set_node_owner("other", "osvc", Some(Owner::Tenant("other".into())));
        fleet.set_node_owner("other", "obare", None);
        fleet.tenants = vec![co, other];
        fleet
    }

    /// sc-9040 review: a service is the tenant's only with that tenant's token. Another tenant's send token of the same
    /// name is refused here, even towards an agent, and isn't this tenant's infrastructure.
    #[test]
    fn a_service_is_its_tokens_tenants_alone() {
        let p = Compiled::parse(BUILTIN).unwrap();
        let mut fleet = two_tenants(&["nathan", "david"]);
        for t in &mut fleet.tenants {
            t.services.push("service:deck".into());
        }
        let co = fleet.tenant("co").unwrap();
        let ok = |home: &str, verb: &str, target: &str| {
            p.decide_in(Some(Scope::from_home(&fleet, co, Some(home))), "service:deck", verb, target, false)
                .unwrap()
                .allowed
        };
        assert!(ok("co", "attach", "api@nmac"), "co's own deck");
        assert!(ok("co", "attach", "hub@svc"));
        for verb in ["attach", "message", "read"] {
            assert!(!ok("other", verb, "api@nmac"), "other's deck may not {verb} co's session");
            assert!(!ok("other", verb, "hub@svc"));
        }
        let d = p.decide_in(Some(Scope::from_home(&fleet, co, Some("other"))), "service:deck", "read", "x@nmac", false);
        assert!(d.unwrap().because[0].contains("isn't a member of co"));
        assert!(!p.outside_to_tenant(Some(Scope::from_home(&fleet, co, Some("co"))), "service:deck", "hub@svc"));
        assert!(p.outside_to_tenant(Some(Scope::from_home(&fleet, co, Some("other"))), "service:deck", "hub@svc"));
        // Deciders: a service is a member only of its token's tenant.
        let ids = |home| {
            fleet.deciders_from(Some(home), "service:deck", "api@nmac").iter().map(|t| t.id.clone()).collect::<Vec<_>>()
        };
        assert_eq!(ids("other"), ["other", "co"]);
        assert_eq!(ids("co"), ["co"]);
    }

    /// sc-9040 review: in a tenant of one person (where nodes nobody owns reach everything), another tenant's team,
    /// tenant and ownerless nodes reach nothing, even admitted: they're someone else's, never nobody's.
    #[test]
    fn another_tenants_nodes_reach_nothing_in_a_tenant_of_one() {
        let p = Compiled::parse(BUILTIN).unwrap();
        let fleet = two_tenants(&["nathan"]);
        let co = fleet.tenant("co").unwrap();
        let scope = Some(Scope::new(&fleet, co));
        let ok = |who: &str, verb: &str, target: &str| p.decide_in(scope, who, verb, target, false).unwrap().allowed;
        for who in ["ci@oteam", "-@osvc", "plugin:pages@osvc", "x@obare"] {
            assert!(co.foreign(&fleet, who), "{who}");
            for verb in ["read", "message", "attach", "start", "use_tool"] {
                assert!(!ok(who, verb, "web@nmac"), "{who} may not {verb} Nathan's session");
                assert!(!ok(who, verb, "hub@svc"), "{who} may not {verb} co's own");
                assert!(!ok(who, verb, "y@bare"), "{who} may not {verb} what nobody owns");
            }
        }
        // co's own ownerless node, and its people's, still do.
        assert!(ok("-@bare", "attach", "web@nmac"));
        assert!(ok("api@nmac", "attach", "hub@svc"));
        // And in their own tenant they're the tenant's.
        let other = fleet.tenant("other").unwrap();
        let theirs = Some(Scope::new(&fleet, other));
        assert!(p.decide_in(theirs, "-@osvc", "attach", "ci@oteam", false).unwrap().allowed);
    }

    /// sc-9040 review: `owners:` gives what's on a node by the node alone, since agents name their own tabs.
    #[test]
    fn owners_name_nodes_never_tabs() {
        let bad = |pattern: &str| {
            Compiled::parse(&format!("version: 2\ndefault: allow\nowners:\n  \"{pattern}\": team:eng\n"))
                .err()
                .map(|e| e.to_string())
        };
        for pattern in ["ci@*", "ci@build", "plugin:runner@*", "tool:browser@laptop"] {
            assert!(bad(pattern).is_some_and(|e| e.contains("by their tab")), "{pattern}");
        }
        for pattern in ["*@build", "-@build", "*@build-*", "page:handbook/*", "service:inbox/x/*"] {
            assert_eq!(bad(pattern), None, "{pattern}");
        }
        let p = Compiled::parse("version: 2\ndefault: allow\nowners:\n  \"*@build\": team:eng\n").unwrap();
        let (fleet, tenant) = company(&["nathan", "david"]);
        let scope = Some(Scope::new(&fleet, &tenant));
        assert_eq!(p.owner_of(scope, "ci@build"), "team:eng");
        assert_eq!(p.owner_of(scope, "tool:shell@build"), "team:eng");
        assert_eq!(p.owner_of(scope, "ci@nmac"), "person:nathan", "a session called ci elsewhere claims nothing");
    }

    /// sc-9040 review: a handle that names a space `owners:` gives someone else collides with it; the name convention
    /// yields to `owners:` wherever it reaches.
    #[test]
    fn a_handle_naming_someone_elses_space_collides() {
        let p = Compiled::parse(
            "version: 2\ndefault: allow\nowners:\n  \"page:handbook/*\": team:eng\n  \"app:tools/calc\": team:eng\n  \"page:sam/*\": person:sam\n  \"page:*\": team:eng\n",
        )
        .unwrap();
        assert_eq!(p.space_claimed("handbook"), Some(("page:handbook/*".into(), "team:eng".into())));
        assert_eq!(p.space_claimed("tools"), Some(("app:tools/calc".into(), "team:eng".into())));
        assert_eq!(p.space_claimed("sam"), None, "their own space");
        assert_eq!(p.space_claimed("dana"), None, "a catch-all names no space");
        let (fleet, mut tenant) = company(&["nathan"]);
        tenant.people.insert(
            "handbook".into(),
            crate::directory::Person { id: "p_hb".into(), role: "member".into(), teams: vec![] },
        );
        let scope = Some(Scope::new(&fleet, &tenant));
        assert_eq!(p.owner_of(scope, "page:handbook/start"), "team:eng", "owners: wins over the name");
    }

    /// sc-9040 review: a service's path names an owner only when the service says it does (`owner_paths:`). The
    /// sign-in service's workload check and a lease are nobody's, so a tenant of one person's nodes keeps them, and a
    /// person whose handle is spelled like the path's segment gets nothing from it.
    #[test]
    fn service_paths_name_owners_only_where_the_service_says_so() {
        use crate::people::Owner;
        let p = Compiled::parse(BUILTIN).unwrap();
        let (mut fleet, tenant) = company(&["nathan"]);
        fleet.set_node_owner("co", "agents", Some(Owner::Person("p_nathan".into())));
        let scope = Some(Scope::new(&fleet, &tenant));
        let ok = |p: &Compiled, s, who: &str, verb: &str, target: &str| {
            p.decide_in(s, who, verb, target, false).unwrap().allowed
        };
        assert!(ok(&p, scope, "-@agents", "read", "service:workload/openbao-workload"));
        assert!(ok(&p, scope, "plugin:leases@agents", "write", "service:leases/gmail-filter/k1"));
        // People named like the segments: still nobody's.
        let (mut fleet, mut tenant) = company(&["nathan", "openbao-workload", "gmail-filter", "kind"]);
        fleet.set_node_owner("co", "agents", Some(Owner::Person("p_nathan".into())));
        // An admin's machine: a workload token goes only to the admins' machines once there are more people (sc-10307).
        if let Some(n) = tenant.people.get_mut("nathan") {
            n.role = "admin".into();
        }
        let scope = Some(Scope::new(&fleet, &tenant));
        for target in ["service:workload/openbao-workload", "service:leases/gmail-filter/k1", "service:leases/kind/x"] {
            assert_eq!(p.owner_of(scope, target), "", "{target}");
        }
        assert!(ok(&p, scope, "-@agents", "read", "service:workload/openbao-workload"));
        assert!(ok(&p, scope, "plugin:leases@agents", "write", "service:leases/gmail-filter/k1"));
        assert!(!ok(&p, scope, "person:gmail-filter", "write", "service:leases/gmail-filter/k1"), "no own-default");
        assert!(!ok(&p, scope, "person:kind", "read", "service:leases/kind/x"));
        // Inbox services name their owners, as before: people's own default is unchanged there.
        assert_eq!(p.owner_of(scope, "service:inbox/kind/inbox"), "person:kind");
        assert_eq!(p.owner_of(scope, "service:quietdeck/team:eng/inbox"), "team:eng");
        assert!(ok(&p, scope, "person:kind", "read", "service:inbox/kind/inbox"));
        assert!(!ok(&p, scope, "person:nathan", "read", "service:inbox/kind/inbox"));
        // A policy says which services do, replacing the built-in list.
        let own = Compiled::parse("version: 2\ndefault: allow\nowner_paths: [deck]\n").unwrap();
        assert_eq!(own.owner_of(scope, "service:deck/kind/notes"), "person:kind");
        assert_eq!(own.owner_of(scope, "service:inbox/kind/inbox"), "");
        assert!(Compiled::parse("version: 2\ndefault: allow\nowner_paths: [\"a/b\"]\n").is_err());
    }

    /// sc-9040 review: a page or app space named after one of the tenant's people is theirs, so on a plane with several
    /// people one person's agents can't write another's space; `owners:` still wins, and other spaces have no owner.
    #[test]
    fn a_space_named_after_a_person_is_theirs() {
        let p = Compiled::parse(BUILTIN).unwrap();
        let (fleet, tenant) = company(&["nathan", "david"]);
        let scope = Some(Scope::new(&fleet, &tenant));
        let ok = |p: &Compiled, who: &str, verb: &str, target: &str| {
            p.decide_in(scope, who, verb, target, false).unwrap().allowed
        };
        assert_eq!(p.owner_of(scope, "page:david/notes"), "person:david");
        assert_eq!(p.owner_of(scope, "app:david/calc"), "person:david");
        assert_eq!(p.owner_of(scope, "page:handbook/start"), "");
        assert!(!ok(&p, "api@nmac", "write", "page:david/notes"));
        assert!(!ok(&p, "api@nmac", "write", "app:david/calc"));
        assert!(ok(&p, "api@dmac", "write", "page:david/notes"));
        assert!(ok(&p, "person:david", "write", "page:david/notes"), "their own, by the people's default");
        // A space nobody owns is the admins' once there are two people (sc-10302); both here are members.
        assert!(!ok(&p, "api@nmac", "write", "page:handbook/start"), "a space nobody owns");
        let owned = Compiled::parse("version: 2\ndefault: allow\nowners:\n  \"page:david/*\": team:eng\n").unwrap();
        assert_eq!(owned.owner_of(scope, "page:david/notes"), "team:eng");
        assert!(!ok(&owned, "api@dmac", "write", "page:david/notes"), "the team's now: members only read it");
        assert!(ok(&owned, "api@nmac", "read", "page:david/notes"));
    }

    /// sc-9040 review: an agent on a node owned by someone who isn't a member here reaches nothing here, unlike a node
    /// nobody owns (which, with one person, reaches everything).
    #[test]
    fn an_outsiders_agents_reach_nothing() {
        use crate::people::Owner;
        let p = Compiled::parse(BUILTIN).unwrap();
        for people in [&["nathan"][..], &["nathan", "david"][..]] {
            let (mut fleet, tenant) = company(people);
            fleet.set_node_owner("co", "cmac", Some(Owner::Person("p_carol".into())));
            let scope = Some(Scope::new(&fleet, &tenant));
            let ok =
                |who: &str, verb: &str, target: &str| p.decide_in(scope, who, verb, target, false).unwrap().allowed;
            for verb in ["read", "message", "attach"] {
                assert!(!ok("x@cmac", verb, "web@nmac"), "{people:?}: {verb}");
                assert!(!ok("x@cmac", verb, "y@bare"), "{people:?}: {verb}, even what nobody owns");
            }
            assert!(!ok("x@cmac", "read", "hub@svc"));
            assert_eq!(ok("-@bare", "read", "web@nmac"), people.len() == 1, "{people:?}: an ownerless node");
        }
    }

    /// `acl test` decides inside a tenant (sc-9040 review): offline, every node a case names has an owner, so what an
    /// agent reaches is modelled rather than always allowed; with the control plane's tenant, its owners count, and a
    /// case's `owner` is laid over them.
    #[test]
    fn acl_test_decides_inside_a_tenant() {
        let p = Compiled::parse(BUILTIN).unwrap();
        let cases: Vec<Case> = yaml_serde::from_str(
            "- { from: -@agents, owner: person:nathan, can: read, to: service:workload/openbao-workload, expect: allow }\n\
             - { from: plugin:leases@agents, owner: person:nathan, can: write, to: service:leases/gmail-filter/k1, expect: allow }\n",
        )
        .unwrap();
        assert_eq!(run_cases(&p, &cases, None).unwrap(), Vec::<String>::new());
        // Read as owners (the first review's reading), both are someone else's and refused: the cases catch it, where
        // `acl test` used to decide without a tenant and allow them whatever owned them.
        let old = Compiled::parse("version: 2\ndefault: allow\nowner_paths: [workload, leases]\n").unwrap();
        let failures = run_cases(&old, &cases, None).unwrap();
        assert_eq!(failures.len(), 2, "{failures:?}");
        assert!(failures[0].contains("expected allow, got deny"), "{failures:?}");
        // In the real tenant: Nathan's agent doesn't read David's session, unless the case says Nathan owns both.
        let (fleet, tenant) = company(&["nathan", "david"]);
        let real: Vec<Case> = yaml_serde::from_str(
            "- { from: api@nmac, can: read, to: notes@dmac, expect: deny }\n\
             - { from: api@dmac, owner: person:david, can: read, to: notes@dmac, expect: allow }\n\
             - { from: api@nmac, owner: person:david, can: read, to: notes@dmac, expect: allow }\n\
             - { from: person:nathan, can: read, to: notes@dmac, expect: deny }\n\
             - { from: person:david, can: read, to: notes@dmac, expect: allow }\n",
        )
        .unwrap();
        assert_eq!(run_cases(&p, &real, Some((&fleet, &tenant))).unwrap(), Vec::<String>::new());
        // A real tenant that admits only its own nodes' agents (no `*`), as a company's does: a case about a node it
        // doesn't have, with an owner, is enrolled and admitted for the case, so the policy decides it, not membership.
        let mut strict = tenant.clone();
        strict.agents = vec!["*@nmac".into(), "*@dmac".into()];
        let unknown: Vec<Case> = yaml_serde::from_str(
            "- { from: qa@newlaptop, owner: person:nathan, can: read, to: web@nmac, expect: allow }\n\
             - { from: qa@newlaptop, owner: person:nathan, can: read, to: notes@dmac, expect: deny }\n",
        )
        .unwrap();
        assert_eq!(run_cases(&p, &unknown, Some((&fleet, &strict))).unwrap(), Vec::<String>::new());
        let (f, t) = unknown[1].world(Some((&fleet, &strict)));
        let d = p.decide_in(Some(Scope::new(&f, &t)), "qa@newlaptop", "read", "notes@dmac", false).unwrap();
        assert!(
            !d.because.iter().any(|b| b.contains("isn't a member")),
            "refused by the policy, not membership: {:?}",
            d.because
        );
        // Offline, the nodes a case names are one owner's when it gives one; a case about an agent with no owner is decided
        // outside any tenant, as `acl test` always decided it.
        let offline: Vec<Case> = yaml_serde::from_str(
            "- { from: api@nmac, can: read, to: notes@dmac, expect: allow }\n\
             - { from: person:sam, can: read, to: notes@dmac, expect: deny }\n\
             - { from: person:sam, owner: person:sam, can: read, to: notes@dmac, expect: allow }\n",
        )
        .unwrap();
        assert_eq!(run_cases(&p, &offline, None).unwrap(), Vec::<String>::new());
    }
}
