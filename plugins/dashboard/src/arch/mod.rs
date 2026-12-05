//! The Architecture page: the fleet as an architecture diagram, in one of several layouts and a light or dark theme,
//! exported as SVG or PNG for a report. Everything is drawn here as SVG, with fixed layouts (no layout engine, no
//! script): what changes between fleets is how many of each thing there are, not the shape.
//!
//! What it shows, from what the control plane knows: the machines and their nodes (one per Unix user) with their
//! plugins; the webhook endpoints and the services that post to them, each line green with a lock when the delivery's
//! signature is checked and amber when only the secret in its address protects it; and the outside services the
//! nodes' plugins call.

mod access;
mod cloud;
mod columns;
pub mod logos;
mod network;
mod radial;
mod secrets;
mod zones;

use std::fmt::Write as _;

use crate::model::{Endpoint, Snapshot};
use crate::views::esc;

/// The layouts, in the order the switch shows them: (query value, name, what it's for).
pub const LAYOUTS: &[(&str, &str, &str)] = &[
    ("cloud", "Cloud", "Nested boxes by where things run, like a cloud provider's diagram"),
    ("columns", "Columns", "Left to right in the order a delivery travels"),
    ("zones", "Zones", "Trust zones with numbered flows and a table of them, for an audit report"),
    ("radial", "Radial", "The control plane in the middle, machines and outside services around it"),
    (
        "access",
        "Access",
        "Who may use what: every role against everything it could reach, as the access policy decides",
    ),
    (
        "secrets",
        "Secrets",
        "Where each secret is kept, the node that sends it, and the nodes it reaches, sealed to each one",
    ),
    ("network", "Network", "What each machine runs on, the networks it's on, and the ports it opens on each"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    /// Follows the reader's light or dark setting (on the page only; an export picks one).
    Auto,
    Light,
    Dark,
}

impl Theme {
    pub fn parse(s: Option<&str>) -> Theme {
        match s {
            Some("light") => Theme::Light,
            Some("dark") => Theme::Dark,
            _ => Theme::Auto,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Theme::Auto => "auto",
            Theme::Light => "light",
            Theme::Dark => "dark",
        }
    }
}

pub fn layout(s: Option<&str>) -> &'static str {
    LAYOUTS.iter().find(|(k, _, _)| Some(*k) == s).map_or(LAYOUTS[0].0, |(k, _, _)| k)
}

// ------------------------------------------------------------------ the model

/// What a node is for, from the plugins it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Runs agent sessions (a session manager or a harness plugin).
    Agents,
    /// Runs a service and no sessions (sign-in, pages, a secrets source).
    Service,
}

pub struct ANode {
    pub name: String,
    pub user: String,
    pub online: bool,
    pub role: Role,
    pub plugins: Vec<String>,
    pub sessions: usize,
}

pub struct AMachine {
    pub name: String,
    /// The OS's logo slug, when the node says which OS it runs.
    pub os: Option<&'static str>,
    pub nodes: Vec<ANode>,
    /// Where it runs, from the first of its nodes that reports it (they share the machine).
    pub placement: Option<crate::model::Placement>,
}

impl AMachine {
    /// "VM (kvm) on rack-1", "Container (lxc)", "Physical machine", "Hetzner VM"; None when no node reports it.
    pub fn kind_label(&self) -> Option<String> {
        let p = self.placement.as_ref()?;
        let what = match p.kind.as_str() {
            "vm" => "VM",
            "container" => "Container",
            _ => "Physical machine",
        };
        let mut s = match (&p.provider, &p.engine) {
            (Some(pr), _) if p.kind == "machine" => format!("{} dedicated server", provider_name(pr)),
            (Some(pr), _) => format!("{} {what}", provider_name(pr)),
            (None, Some(e)) => format!("{what} ({e})"),
            (None, None) => what.to_string(),
        };
        if let Some(h) = &p.host {
            s.push_str(&format!(" on {h}"));
        }
        Some(s)
    }
}

/// A cloud's name as people write it.
pub fn provider_name(p: &str) -> String {
    match p {
        "aws" => "AWS".into(),
        "gcp" => "Google Cloud".into(),
        "azure" => "Azure".into(),
        "digitalocean" => "DigitalOcean".into(),
        "openstack" => "OpenStack".into(),
        "upcloud" => "UpCloud".into(),
        _ => title_case(p),
    }
}

impl AMachine {
    pub fn online(&self) -> bool {
        self.nodes.iter().any(|n| n.online)
    }
}

/// How a webhook delivery is protected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Guard {
    /// The sender signs each delivery and the control plane checks it.
    Signed,
    /// Only the secret in the endpoint's address.
    UrlSecret,
}

/// A service that posts to one of the fleet's webhook endpoints.
pub struct Sender {
    /// The endpoint's label.
    pub endpoint: String,
    pub channel: String,
    pub brand: Brand,
    pub guard: Guard,
    pub events: i64,
}

/// An outside service a node's plugin calls.
pub struct Outbound {
    pub brand: Brand,
    /// What calls it.
    pub why: String,
    /// The nodes that call it.
    pub from: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Brand {
    pub name: String,
    /// A Simple Icons slug, or a glyph of ours (`webhook`, `pulse`, `chat`).
    pub logo: &'static str,
}

pub struct Fleet {
    pub machines: Vec<AMachine>,
    pub senders: Vec<Sender>,
    pub outbound: Vec<Outbound>,
    /// The access map, when the control plane gave one (the Access layout only).
    pub access: Option<crate::model::AccessMap>,
    /// Where each secret is kept and how it reaches the nodes that use it, from the secrets plugins' readings.
    pub secrets: Vec<Flow>,
}

/// One source of secrets: where they're kept, the node (its own Unix user) that sends them, and what each receiving
/// node gets. Every delivery crosses the control plane sealed to the receiving node's key.
pub struct Flow {
    pub brand: Brand,
    /// What this source holds or who it's for: a 1Password role, a cookie set.
    pub about: String,
    pub source_node: String,
    pub deliveries: Vec<Delivery>,
}

pub struct Delivery {
    pub node: String,
    pub what: String,
    /// Each use waits for the person's approval (1Password's "ask each time" items).
    pub ask: bool,
}

/// Plugins that mean a node runs agent sessions.
const AGENT_PLUGINS: &[&str] = &["herdr", "claude-code", "codex", "tmux", "rex", "acp", "t3code", "zellij"];

/// The brand of a webhook sender, from the endpoint's reader, else words in its label.
fn sender_brand(e: &Endpoint) -> Brand {
    let label = e.label.to_lowercase();
    let reader = e.config.reader.as_deref().unwrap_or("");
    let by_word: &[(&str, &str, &'static str)] = &[
        ("github", "GitHub", "github"),
        ("gitlab", "GitLab", "gitlab"),
        ("bitbucket", "Bitbucket", "bitbucket"),
        ("sentry", "Sentry", "sentry"),
        ("circleci", "CircleCI", "circleci"),
        ("buildkite", "Buildkite", "buildkite"),
        ("jenkins", "Jenkins", "jenkins"),
        ("alertmanager", "Alertmanager", "prometheus"),
        ("alerts", "Alertmanager", "prometheus"),
        ("grafana", "Grafana", "grafana"),
        ("argocd", "Argo CD", "argo"),
        ("argo", "Argo CD", "argo"),
        ("gatus", "Gatus", "pulse"),
        ("uptime", "Uptime Kuma", "uptimekuma"),
        ("stripe", "Stripe", "stripe"),
        ("linear", "Linear", "linear"),
        ("pagerduty", "PagerDuty", "pagerduty"),
        ("datadog", "Datadog", "datadog"),
        ("vercel", "Vercel", "vercel"),
        ("netlify", "Netlify", "netlify"),
        ("gitea", "Gitea", "gitea"),
        ("slack", "Slack", "chat"),
    ];
    if let Some((_, name, logo)) = by_word.iter().find(|(w, _, _)| *w == reader && !reader.is_empty()) {
        return Brand { name: name.to_string(), logo };
    }
    match by_word.iter().find(|(w, _, _)| label.contains(w)) {
        Some((_, name, logo)) => {
            // `talira-gatus` is Talira's Gatus: keep the owner's word in front of the brand's name.
            let owner = label.split(['-', '_', ' ']).find(|p| !p.is_empty() && !by_word.iter().any(|(w, _, _)| p == w));
            let name = match owner {
                Some(o) if label.split(['-', '_', ' ']).count() > 1 => format!("{} {name}", title_case(o)),
                _ => name.to_string(),
            };
            Brand { name, logo }
        }
        None => Brand { name: e.label.clone(), logo: "webhook" },
    }
}

fn title_case(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

fn os_logo(os: &str) -> Option<&'static str> {
    let os = os.to_lowercase();
    [
        ("mac", "apple"),
        ("darwin", "apple"),
        ("debian", "debian"),
        ("ubuntu", "ubuntu"),
        ("fedora", "fedora"),
        ("arch", "archlinux"),
        ("nixos", "nixos"),
        ("linux", "linux"),
    ]
    .iter()
    .find(|(w, _)| os.contains(w))
    .map(|(_, l)| *l)
}

/// The secrets flows, from the readings the secrets plugins publish:
/// - `secrets.grants` (the 1Password plugin, one per role): its items, read ahead or asked for each run, and its nodes;
/// - `cookies.share` (the cookies plugin, one per set): the sites' cookies, read from the browser, and the nodes they go
///   to;
/// - the AI auth hub (a node whose `ai-auth` plugin serves `hub`): Claude and Codex sign-ins for every node that runs
///   them.
fn flows(s: &Snapshot, machines: &[AMachine]) -> Vec<Flow> {
    let mut out: Vec<Flow> = vec![];
    let strs = |v: &serde_json::Value| -> Vec<String> {
        v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect()
    };
    // One flow per 1Password source node, its roles in each delivery's words.
    let mut grants: Vec<&crate::model::Reading> = s.readings.iter().filter(|r| r.kind == "secrets.grants").collect();
    grants.sort_by(|a, b| (&a.node, &a.key).cmp(&(&b.node, &b.key)));
    for r in grants {
        let items = r.data["items"].as_array().cloned().unwrap_or_default();
        let read = items.iter().filter(|i| i["access"] == "read").count();
        let ask = items.iter().filter(|i| i["access"] == "ask").count();
        let role = r.data["role"].as_str().unwrap_or("a role").to_string();
        let i = match out.iter().position(|f| f.brand.logo == "1password" && f.source_node == r.node) {
            Some(i) => i,
            None => {
                out.push(Flow {
                    brand: Brand { name: "1Password".into(), logo: "1password" },
                    about: String::new(),
                    source_node: r.node.clone(),
                    deliveries: vec![],
                });
                out.len() - 1
            }
        };
        let fl = &mut out[i];
        fl.about = if fl.about.is_empty() {
            format!("role {role}")
        } else {
            format!("{}, {role}", fl.about.replacen("role ", "roles ", 1))
        };
        for n in strs(&r.data["nodes"]) {
            if read > 0 {
                let what = format!("{} ({role}) delivered ahead", count(read, "item", "items"));
                fl.deliveries.push(Delivery { node: n.clone(), what, ask: false });
            }
            if ask > 0 {
                let what = format!("{} ({role}): asks each run", count(ask, "item", "items"));
                fl.deliveries.push(Delivery { node: n.clone(), what, ask: true });
            }
        }
    }
    let mut shares: Vec<&crate::model::Reading> = s.readings.iter().filter(|r| r.kind == "cookies.share").collect();
    shares.sort_by(|a, b| a.key.cmp(&b.key));
    for r in shares {
        let set = r.data["set"].as_str().unwrap_or(&r.key);
        let domains = strs(&r.data["domains"]).join(", ");
        let what = if domains.is_empty() { format!("{set} cookies") } else { format!("{domains} cookies") };
        out.push(Flow {
            brand: Brand { name: "Browser cookies".into(), logo: "googlechrome" },
            about: format!("set {set}, from the browser"),
            source_node: r.node.clone(),
            deliveries: strs(&r.data["to"])
                .into_iter()
                .map(|n| Delivery { node: n, what: what.clone(), ask: false })
                .collect(),
        });
    }
    let hub = s.nodes.iter().find(|n| {
        n.status.as_ref().is_some_and(|st| {
            st.plugins.iter().any(|p| p.enabled && p.name == "ai-auth" && p.services.iter().any(|x| x == "hub"))
        })
    });
    if let Some(hub) = hub {
        let mut deliveries = vec![];
        for n in machines.iter().flat_map(|m| &m.nodes) {
            if n.plugins.iter().any(|p| p == "claude-code") {
                deliveries.push(Delivery { node: n.name.clone(), what: "Claude setup tokens".into(), ask: false });
            }
            if n.plugins.iter().any(|p| p == "codex") {
                deliveries.push(Delivery { node: n.name.clone(), what: "Codex sign-in".into(), ask: false });
            }
        }
        out.push(Flow {
            brand: Brand { name: "Claude and Codex accounts".into(), logo: "claude" },
            about: "sign-ins held by the AI auth hub".into(),
            source_node: hub.name.clone(),
            deliveries,
        });
    }
    out
}

impl Fleet {
    pub fn from(s: &Snapshot) -> Fleet {
        let mut machines = vec![];
        for (name, nodes) in s.machines() {
            let os = nodes.iter().find_map(|n| n.status.as_ref().and_then(|st| st.os.as_deref()).and_then(os_logo));
            let placement = nodes.iter().find_map(|n| n.status.as_ref().and_then(|st| st.placement.clone()));
            let nodes = nodes
                .iter()
                .map(|n| {
                    let plugins: Vec<String> = n
                        .status
                        .as_ref()
                        .map(|st| st.plugins.iter().filter(|p| p.enabled).map(|p| p.name.clone()).collect())
                        .unwrap_or_default();
                    let role = if plugins.iter().any(|p| AGENT_PLUGINS.contains(&p.as_str()))
                        || s.sessions.iter().any(|x| x.node == n.name)
                    {
                        Role::Agents
                    } else {
                        Role::Service
                    };
                    ANode {
                        name: n.name.clone(),
                        user: n.user.clone().unwrap_or_default(),
                        online: n.online,
                        role,
                        sessions: s.sessions.iter().filter(|x| x.node == n.name).count(),
                        plugins,
                    }
                })
                .collect();
            machines.push(AMachine { name, os, nodes, placement });
        }
        // Machines with agents first, then the rest; each by name.
        machines.sort_by_key(|m| (!m.nodes.iter().any(|n| n.role == Role::Agents), m.name.clone()));

        let senders = s
            .endpoints
            .iter()
            .map(|e| Sender {
                endpoint: e.label.clone(),
                channel: e.channel.clone(),
                brand: sender_brand(e),
                guard: if e.signed { Guard::Signed } else { Guard::UrlSecret },
                events: e.event_count,
            })
            .collect();

        // Outside services, from the plugins that call them.
        let calls: &[(&str, &str, &'static str, &str)] = &[
            ("claude-code", "Claude", "claude", "agent sessions"),
            ("ai-auth", "Claude", "claude", "agent sessions"),
            ("1password", "1Password", "1password", "secrets source"),
            ("matrix", "Matrix", "matrix", "chat rooms"),
            ("slack", "Slack", "chat", "chat and mentions"),
            ("telegram", "Telegram", "telegram", "chat"),
            ("discord", "Discord", "discord", "chat"),
        ];
        let mut outbound: Vec<Outbound> = vec![];
        for m in &machines {
            for n in &m.nodes {
                for p in &n.plugins {
                    let Some((_, name, logo, why)) = calls.iter().find(|(k, _, _, _)| k == p) else { continue };
                    match outbound.iter_mut().find(|o| o.brand.name == *name) {
                        Some(o) => {
                            if !o.from.contains(&n.name) {
                                o.from.push(n.name.clone());
                            }
                        }
                        None => outbound.push(Outbound {
                            brand: Brand { name: name.to_string(), logo },
                            why: why.to_string(),
                            from: vec![n.name.clone()],
                        }),
                    }
                }
            }
        }
        let secrets = flows(s, &machines);
        Fleet { machines, senders, outbound, access: s.access.clone(), secrets }
    }

    pub fn node_count(&self) -> usize {
        self.machines.iter().map(|m| m.nodes.len()).sum()
    }
}

// ------------------------------------------------------------------ drawing

/// An SVG being written: a few shapes, each with a class the theme styles.
pub struct Svg {
    pub o: String,
}

impl Svg {
    pub fn new() -> Svg {
        Svg { o: String::new() }
    }
    pub fn rect(&mut self, x: f64, y: f64, w: f64, h: f64, rx: f64, class: &str) {
        let _ =
            write!(self.o, r#"<rect class="{class}" x="{x:.1}" y="{y:.1}" width="{w:.1}" height="{h:.1}" rx="{rx}"/>"#);
    }
    pub fn text(&mut self, x: f64, y: f64, class: &str, s: &str) {
        let _ = write!(self.o, r#"<text class="{class}" x="{x:.1}" y="{y:.1}">{}</text>"#, esc(s));
    }
    pub fn text_mid(&mut self, x: f64, y: f64, class: &str, s: &str) {
        let _ = write!(self.o, r#"<text class="{class}" x="{x:.1}" y="{y:.1}" text-anchor="middle">{}</text>"#, esc(s));
    }
    pub fn text_end(&mut self, x: f64, y: f64, class: &str, s: &str) {
        let _ = write!(self.o, r#"<text class="{class}" x="{x:.1}" y="{y:.1}" text-anchor="end">{}</text>"#, esc(s));
    }
    pub fn path(&mut self, d: &str, class: &str) {
        let _ = write!(self.o, r#"<path class="{class}" d="{d}"/>"#);
    }
    pub fn circle(&mut self, x: f64, y: f64, r: f64, class: &str) {
        let _ = write!(self.o, r#"<circle class="{class}" cx="{x:.1}" cy="{y:.1}" r="{r}"/>"#);
    }
    /// A logo `size` wide with its top left at (x, y): the brand's colour, or the ink colour for a black mark (so it
    /// shows on the dark theme), or `mono` to draw it in the ink colour whatever it is.
    pub fn logo(&mut self, slug: &str, x: f64, y: f64, size: f64, mono: bool) {
        let s = size / 24.0;
        let _ = write!(self.o, r#"<g transform="translate({x:.1} {y:.1}) scale({s:.3})">"#);
        match slug {
            "webhook" => self.o.push_str(r#"<path class="a-glyph" d="M9 7.5a3 3 0 1 1 4.6 2.5L16.5 15M7 13.3a3 3 0 1 0 3.6 4.7h6M17.6 13a3 3 0 1 1-1.1 5.7"/>"#),
            "pulse" => self.o.push_str(r#"<path class="a-glyph" d="M2 13h4l2-6 4 12 3-9 2 3h5"/>"#),
            "chat" => self.o.push_str(r#"<path class="a-glyph" d="M4 5h16v11H9l-5 4z"/>"#),
            "fleetlayer" => self.o.push_str(r#"<path class="a-glyph a-glyph-accent" d="M3 7l9-4 9 4-9 4zM3 12l9 4 9-4M3 17l9 4 9-4"/>"#),
            _ => match logos::logo(slug) {
                Some(l) => {
                    let _ = write!(self.o, "<title>{}</title>", esc(l.title));
                    let dark = matches!(l.hex, "000000" | "181717" | "191919" | "242424" | "343434" | "362D59" | "003B57");
                    if mono || dark {
                        let _ = write!(self.o, r#"<path class="a-logo-ink" d="{}"/>"#, l.path);
                    } else {
                        let _ = write!(self.o, r##"<path fill="#{}" d="{}"/>"##, l.hex, l.path);
                    }
                }
                None => self.o.push_str(r#"<path class="a-glyph" d="M9 7.5a3 3 0 1 1 4.6 2.5L16.5 15M7 13.3a3 3 0 1 0 3.6 4.7h6M17.6 13a3 3 0 1 1-1.1 5.7"/>"#),
            },
        }
        self.o.push_str("</g>");
    }
    /// The lock that marks a signed delivery's line, centred on (x, y).
    pub fn lock(&mut self, x: f64, y: f64) {
        let _ = write!(
            self.o,
            r#"<g class="a-lock" transform="translate({x:.1} {y:.1})"><rect x="-6" y="-2" width="12" height="9" rx="2"/><path d="M-3.5-2v-2.5a3.5 3.5 0 0 1 7 0V-2"/></g>"#
        );
    }
    /// The open ring that marks a delivery protected only by its address's secret.
    pub fn ring(&mut self, x: f64, y: f64) {
        self.circle(x, y, 5.0, "a-ring");
    }
    /// The mark on a webhook's line for its guard.
    pub fn guard_mark(&mut self, g: Guard, x: f64, y: f64) {
        match g {
            Guard::Signed => self.lock(x, y),
            Guard::UrlSecret => self.ring(x, y),
        }
    }
    /// A pill with a word in it, `w` wide; returns its width.
    pub fn chip(&mut self, x: f64, y: f64, label: &str, class: &str) -> f64 {
        let w = text_w(label, 6.0) + 12.0;
        self.rect(x, y, w, 16.0, 8.0, &format!("a-chip {class}"));
        self.text_mid(x + w / 2.0, y + 11.5, "a-chip-t", label);
        w
    }
}

pub fn guard_class(g: Guard) -> &'static str {
    match g {
        Guard::Signed => "e-signed",
        Guard::UrlSecret => "e-secret",
    }
}

/// `n thing` or `n things`.
pub fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// About how wide `s` is at `per` pixels a character.
pub fn text_w(s: &str, per: f64) -> f64 {
    s.chars().count() as f64 * per
}

/// `s` cut to `n` characters, with an ellipsis when it was longer.
pub fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n.saturating_sub(1)).collect::<String>())
    }
}

/// Lay chips out in rows within `width`, starting at (x0, y0); returns the height they took.
pub fn chips(svg: &mut Svg, labels: &[String], x0: f64, y0: f64, width: f64, class: &str) -> f64 {
    let (mut x, mut y) = (x0, y0);
    for l in labels {
        let w = text_w(l, 6.0) + 12.0;
        if x > x0 && x + w > x0 + width {
            x = x0;
            y += 20.0;
        }
        svg.chip(x, y, l, class);
        x += w + 4.0;
    }
    if labels.is_empty() { 0.0 } else { y - y0 + 16.0 }
}

/// The legend under every layout: what the lines and marks mean. Returns its height.
pub fn legend(svg: &mut Svg, f: &Fleet, x: f64, y: f64, width: f64) -> f64 {
    let mut items: Vec<(&str, &str, &str)> = vec![];
    if f.senders.iter().any(|s| s.guard == Guard::Signed) {
        items.push(("e-signed", "lock", "Webhook: the sender's signature is checked"));
    }
    if f.senders.iter().any(|s| s.guard == Guard::UrlSecret) {
        items.push(("e-secret", "ring", "Webhook: only the secret in its address protects it"));
    }
    items.push(("e-link", "", "Node's link to the control plane (outbound, encrypted)"));
    if !f.outbound.is_empty() {
        items.push(("e-out", "", "Call to an outside service"));
    }
    svg.text(x, y + 12.0, "a-legend-head", "Legend");
    let col = (width / 2.0).max(380.0);
    for (i, (class, mark, label)) in items.iter().enumerate() {
        let (cx, cy) = (x + (i % 2) as f64 * col, y + 34.0 + (i / 2) as f64 * 24.0);
        svg.path(&format!("M{cx:.1} {cy:.1}h40"), class);
        match *mark {
            "lock" => svg.lock(cx + 20.0, cy),
            "ring" => svg.ring(cx + 20.0, cy),
            _ => {}
        }
        svg.text(cx + 52.0, cy + 4.0, "a-meta", label);
    }
    34.0 + items.len().div_ceil(2) as f64 * 24.0
}

/// One layout's SVG, as an element: `class` picks the theme (`t-auto`, `t-light`, `t-dark`).
pub fn svg(f: &Fleet, which: &str, theme: Theme, title: &str) -> String {
    let (body, w, h) = match which {
        "columns" => columns::draw(f, title),
        "zones" => zones::draw(f, title),
        "radial" => radial::draw(f, title),
        "access" => access::draw(f, title),
        "secrets" => secrets::draw(f, title),
        "network" => network::draw(f, title),
        _ => cloud::draw(f, title),
    };
    format!(
        r#"<svg class="arch t-{}" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w:.0} {h:.0}" width="{w:.0}" height="{h:.0}" role="img" aria-label="{}"><rect class="a-bg" width="{w:.0}" height="{h:.0}"/>{body}</svg>"#,
        theme.as_str(),
        esc(title)
    )
}

/// The diagram as a file of its own: the theme's styles and the fonts inside it, so it looks the same in a report,
/// and as an image a browser turns into a PNG.
pub fn standalone(f: &Fleet, which: &str, theme: Theme, title: &str) -> String {
    use base64::Engine as _;
    let theme = if theme == Theme::Auto { Theme::Light } else { theme };
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    let fonts = format!(
        "@font-face{{font-family:Inter;font-weight:100 900;src:url(data:font/woff2;base64,{}) format('woff2')}}@font-face{{font-family:'JetBrains Mono';src:url(data:font/woff2;base64,{}) format('woff2')}}",
        b64(include_bytes!("../../../../web/fonts/inter.woff2")),
        b64(include_bytes!("../../../../web/fonts/jetbrains-mono.woff2"))
    );
    let inner = svg(f, which, theme, title);
    let style = format!("<style>{fonts}{}</style>", CSS);
    let at = inner.find('>').map_or(0, |i| i + 1);
    format!(r#"<?xml version="1.0" encoding="UTF-8"?>{}{style}{}"#, &inner[..at], &inner[at..])
}

/// The theme: every colour a layout uses, for light and dark (also in the page's stylesheet).
pub const CSS: &str = include_str!("../../web/architecture.css");

// ------------------------------------------------------------------ the page

pub fn page(s: &Snapshot, which: &str, theme: Theme) -> String {
    let f = Fleet::from(s);
    let mut o = crate::views::errors(s);
    o.push_str(&crate::views::page_head(
        "Architecture",
        "How the fleet is connected and partitioned: machines and their nodes, the services that send it webhooks and how each is protected, and the outside services it calls.",
    ));
    if f.machines.is_empty() {
        o.push_str(r#"<p class="empty">Nothing to draw yet: no machine has linked to the control plane.</p>"#);
        return o;
    }
    let q = |l: &str, t: Theme| {
        if t == Theme::Auto {
            format!("/architecture?layout={l}")
        } else {
            format!("/architecture?layout={l}&theme={}", t.as_str())
        }
    };
    o.push_str(r#"<div class="arch-bar"><nav class="arch-seg" aria-label="Layout">"#);
    for (k, name, about) in LAYOUTS {
        let _ = write!(
            o,
            r#"<a href="{}" title="{}"{}>{}</a>"#,
            esc(&q(k, theme)),
            esc(about),
            if *k == which { r#" aria-current="true""# } else { "" },
            esc(name)
        );
    }
    o.push_str(r#"</nav><nav class="arch-seg" aria-label="Theme">"#);
    for (t, name) in [(Theme::Auto, "Auto"), (Theme::Light, "Light"), (Theme::Dark, "Dark")] {
        let _ = write!(
            o,
            r#"<a href="{}"{}>{name}</a>"#,
            esc(&q(which, t)),
            if t == theme { r#" aria-current="true""# } else { "" }
        );
    }
    let file = |ext: &str| format!("/architecture.{ext}?layout={which}&theme={}&download=1", theme.as_str());
    let _ = write!(
        o,
        r#"</nav><span class="arch-gap"></span><a class="btn" href="{}" download data-arch-export="svg">Export SVG</a><button class="btn btn-primary" type="button" data-arch-png="{}">Export PNG</button></div>"#,
        esc(&file("svg")),
        esc(&file("svg"))
    );
    let title = "Fleet architecture";
    let _ = write!(
        o,
        r#"<div class="list arch-panel"><div class="arch-scroll">{}</div></div>"#,
        svg(&f, which, theme, title)
    );
    unheard(&mut o, s, crate::views::now_ms());
    o
}

/// The subjects whose events reached no subscriber in the last day, trouble first (sc-9602): each is a sender nobody
/// listens to, so the page says where its last event went and how the session that owns it subscribes.
fn unheard(o: &mut String, s: &Snapshot, now: i64) {
    use crate::views::{ago, sec_head, tile};
    if s.unheard.is_empty() {
        return;
    }
    o.push_str(r#"<section aria-labelledby="unheard-h">"#);
    o.push_str(&sec_head("unheard-h", "Heard by nobody", Some(s.unheard.len()), None));
    o.push_str(r#"<p class="hint">Events in the last day that no session subscribes to. Subscribe the session that owns each one: <code>fleetlayer subscribe &lt;channel&gt; --subject &lt;subject&gt;</code>.</p><div class="list">"#);
    for u in &s.unheard {
        let mut sub = vec![count(u.events as usize, "event", "events")];
        if u.troubles > 0 {
            sub.push(format!("{} trouble", u.troubles));
        }
        sub.push(format!("the last {}", u.last_kind));
        sub.push(match &u.fallback {
            Some(f) => format!("went to {f}"),
            None => "went nowhere".into(),
        });
        let _ = write!(
            o,
            r#"<div class="row">{}<div class="row-body"><p class="row-title">{} <span class="row-meta">on {}</span></p><p class="row-sub">{}</p></div><div class="row-end"><span class="row-meta">{}</span></div></div>"#,
            tile(
                "alert-triangle",
                if u.troubles == 0 {
                    ""
                } else if u.fallback.is_none() {
                    "bad"
                } else {
                    "warn"
                }
            ),
            esc(u.subject.as_deref().unwrap_or("(no subject)")),
            esc(&u.channel),
            esc(&sub.join(" · ")),
            esc(&ago(u.last_at, now)),
        );
    }
    o.push_str("</div></section>");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo() -> Snapshot {
        crate::demo::Demo::new().snapshot()
    }

    #[test]
    fn subjects_nobody_heard_are_listed_under_the_drawing() {
        let mut s = demo();
        let html = page(&s, "cloud", Theme::Auto);
        assert!(html.contains("Heard by nobody"), "the demo has some");
        assert!(html.contains("5 trouble · the last lease.queue · went to lead@laptop"));
        assert!(html.contains("went nowhere"));
        s.unheard[0].subject = Some("<b>x</b>".into());
        assert!(page(&s, "cloud", Theme::Auto).contains("&lt;b&gt;x&lt;/b&gt;"), "a sender's subject is escaped");
        s.unheard.clear();
        assert!(!page(&s, "cloud", Theme::Auto).contains("Heard by nobody"), "nothing to show, no section");
    }

    #[test]
    fn senders_get_their_brand_from_the_reader_or_the_label() {
        let e = |label: &str, reader: Option<&str>| Endpoint {
            label: label.into(),
            config: crate::model::EndpointConfig { reader: reader.map(str::to_string) },
            ..Default::default()
        };
        assert_eq!(sender_brand(&e("ci", Some("github"))).name, "GitHub");
        assert_eq!(sender_brand(&e("talira-gatus", None)).name, "Talira Gatus");
        assert_eq!(sender_brand(&e("talira-gatus", None)).logo, "pulse");
        assert_eq!(sender_brand(&e("sentry", None)).name, "Sentry");
        assert_eq!(sender_brand(&e("orders", None)).logo, "webhook");
    }

    #[test]
    fn secrets_flows_come_from_the_plugins_readings() {
        let f = Fleet::from(&demo());
        let names: Vec<(&str, &str, &str)> =
            f.secrets.iter().map(|x| (x.brand.name.as_str(), x.about.as_str(), x.source_node.as_str())).collect();
        assert_eq!(
            names,
            [
                ("1Password", "roles agents, ci", "edge"),
                ("Browser cookies", "set x, from the browser", "laptop"),
                ("Claude and Codex accounts", "sign-ins held by the AI auth hub", "edge"),
            ]
        );
        let agents: Vec<(&str, &str, bool)> =
            f.secrets[0].deliveries.iter().map(|d| (d.node.as_str(), d.what.as_str(), d.ask)).collect();
        assert_eq!(
            agents,
            [
                ("workers", "3 items (agents) delivered ahead", false),
                ("workers", "2 items (agents): asks each run", true),
                ("studio", "3 items (agents) delivered ahead", false),
                ("studio", "2 items (agents): asks each run", true),
                ("build", "2 items (ci) delivered ahead", false),
            ]
        );
        let hub = &f.secrets[2].deliveries;
        assert!(hub.iter().any(|d| d.node == "build" && d.what == "Codex sign-in"));
        assert!(hub.iter().any(|d| d.node == "laptop" && d.what == "Claude setup tokens"));
    }

    #[test]
    fn every_layout_draws_every_node_and_sender_in_both_themes() {
        let s = demo();
        let f = Fleet::from(&s);
        assert!(!f.senders.is_empty() && f.senders.iter().any(|x| x.guard == Guard::Signed));
        assert!(f.senders.iter().any(|x| x.guard == Guard::UrlSecret));
        for (k, _, _) in LAYOUTS {
            for t in [Theme::Light, Theme::Dark] {
                let g = svg(&f, k, t, "T");
                if *k == "secrets" {
                    // Every source, every receiving node, sealed lines with their locks, and the asks dashed.
                    for fl in &f.secrets {
                        assert!(g.contains(&esc(&fl.brand.name)), "secrets: {}", fl.brand.name);
                        for d in &fl.deliveries {
                            assert!(g.contains(&format!(">{}<", esc(&d.node))), "secrets: {}", d.node);
                        }
                    }
                    assert!(g.contains("a-seal") && g.contains("e-ask"));
                    continue;
                }
                if *k == "access" {
                    // The Access matrix is about roles, not webhooks: a row for every node, and every state's colour.
                    for n in s.nodes.iter() {
                        assert!(g.contains(&format!(">{}<", esc(&n.name))), "access: {}", n.name);
                    }
                    for c in ["c-allowed", "c-ask", "c-some", "c-denied"] {
                        assert!(g.contains(c), "access: {c}");
                    }
                    continue;
                }
                if *k == "network" {
                    // A row per machine, its nodes named; the internet's open ports red, a closed network grey, the
                    // VMs under their host.
                    for m in &f.machines {
                        assert!(g.contains(&format!(">{}<", esc(&m.name))), "network: {}", m.name);
                    }
                    for c in ["n-pill n-public", "n-pill n-lan", "n-pill n-private", "Internet", "Tailnet", "n-host"] {
                        assert!(g.contains(c), "network: {c}");
                    }
                    assert!(g.contains("on build-server"), "a VM names its host");
                    assert!(g.contains("443 https"));
                    continue;
                }
                for x in &f.senders {
                    assert!(g.contains(&esc(&x.brand.name)), "{k}: {}", x.brand.name);
                }
                if *k != "radial" {
                    for n in s.nodes.iter() {
                        assert!(
                            g.contains(&esc(&n.name)) || g.contains(&esc(n.user.as_deref().unwrap_or("?"))),
                            "{k}: {}",
                            n.name
                        );
                    }
                }
                if *k == "cloud" {
                    assert!(g.contains("VM (kvm) on build-server"), "cloud: a VM names its host");
                }
                assert!(g.contains("a-lock"), "{k}: signed lines carry a lock");
                assert!(g.contains(&format!("t-{}", t.as_str())));
            }
        }
    }

    #[test]
    fn the_export_carries_its_styles_and_fonts() {
        let f = Fleet::from(&demo());
        let x = standalone(&f, "cloud", Theme::Auto, "T");
        assert!(x.starts_with("<?xml"));
        assert!(x.contains("t-light"), "auto exports light");
        assert!(x.contains("font/woff2;base64,"));
        assert!(x.contains(".a-lock"));
    }

    #[test]
    fn an_empty_fleet_says_so() {
        assert!(page(&Snapshot::default(), "cloud", Theme::Auto).contains("Nothing to draw"));
    }
}

/// Prints every layout of the demo fleet as standalone SVG, between markers, for looking at:
/// `cargo test -p fleetlayer-dashboard print_demo_diagrams -- --ignored --nocapture`.
#[cfg(test)]
#[test]
#[ignore]
fn print_demo_diagrams() {
    let f = Fleet::from(&crate::demo::Demo::new().snapshot());
    for (k, _, _) in LAYOUTS {
        for t in [Theme::Light, Theme::Dark] {
            println!(
                "=====ARCH {k}-{}=====\n{}\n=====END=====",
                t.as_str(),
                standalone(&f, k, t, "Fleet architecture")
            );
        }
    }
}
