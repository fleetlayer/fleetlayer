//! The leases settings file (`~/.config/fleetlayer/leases.yaml` by default): the kinds of lease the authority hands
//! out.
//!
//! ```yaml
//! kinds:
//!   build-server:             # counted slots: at most 2 held at once, the rest wait in turn
//!     slots: 2
//!     ttl: 2h                 # a lease's limit unless --ttl says less (default 2h)
//!     max_ttl: 12h            # the most --ttl may ask for (default 24h)
//!     idle: 30m               # a session holder idle this long loses it (default 30m)
//!   terraform:                # a lock per named thing: one holder per component, the rest wait in turn
//!     slots: 1
//!     per: component          # slots are counted per value of this payload field
//!     payload:
//!       required: [component]
//!       fields:
//!         component: '[a-z0-9_-]{1,40}(/[a-z0-9_-]{1,40})?'
//!   gmail-filter:             # no slots: any number, each approved once per payload
//!     approval: true
//!     ttl: session            # a session's lease lasts while the session does: no TTL, and resting isn't idle
//!     stalled_after: 6h       # it ends when its session is blocked on the person this long (default 6h)
//!     max_per_holder: 5
//!     events: leases          # start and end events go to this channel
//!     applier: ["-@mail-box"]  # who applies it: may say which values it takes (`lease values`) and report each
//!                             # lease's outcome (`lease applied`); `*` matches any characters
//!     payload:
//!       required: [account, query]
//!       fields:
//!         account: '^[a-z0-9_-]{1,40}$'
//!         query: '.*from:\S+.*'
//! ```
//!
//! A field's pattern must match its whole value.
//!
//! `ttl: session` is for a lease a session keeps for as long as it works (a mail filter while it watches CI for
//! months): no clock ends it. It ends when its holder releases it, when the session stops running or its node goes
//! offline (after their graces), or when the session has been blocked on the person (a prompt nobody answers) for
//! `stalled_after`. A session that rests between events (idle, a finished turn) keeps it: `idle` doesn't apply. A
//! script's lease (tied to a process) still has a TTL: the default 2h (`lease run`'s is `max_ttl`), at most
//! `max_ttl`, and so does a session's that passes `--ttl`. Only a kind without `slots` may say it (a slot must come back when its holder rests), and
//! `max_per_holder` is then the bound on how many one session keeps. A kind changed from `ttl: session` to a duration
//! gives the session-long leases it holds that TTL from the change.
//!
//! ```yaml
//! priority: ["-@agents", "deploy@agents"]   # who may jump the line (`--priority`): `<tab>@<node>` patterns, `*` any
//! ```
//!
//! A priority request goes ahead of everyone waiting, never ahead of a holder. Only callers this list names may ask for
//! one (a deployer someone's fix is waiting on); anyone else asking is refused.

use std::collections::BTreeMap;

use jiff::SignedDuration;
use regex::Regex;
use serde::Deserialize;

pub const DEFAULT_TTL: SignedDuration = SignedDuration::from_hours(2);
pub const DEFAULT_MAX_TTL: SignedDuration = SignedDuration::from_hours(24);
pub const DEFAULT_IDLE: SignedDuration = SignedDuration::from_mins(30);
/// How long a session-long lease's session may stay blocked on the person before the lease ends: a night's sleep and
/// then some, so a question asked late in the evening doesn't cost the session its mail filter.
pub const DEFAULT_STALLED_AFTER: SignedDuration = SignedDuration::from_hours(6);
/// Small enough that the person always sees a payload whole, with its reason, when asked to approve it.
const MAX_PAYLOAD_BYTES: usize = 600;

/// Characters a person can't see: controls, and the zero-width and direction marks that hide or reorder text.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{00ad}' | '\u{034f}' | '\u{061c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
            | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}' | '\u{e0000}'..='\u{e007f}')
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    kinds: BTreeMap<String, RawKind>,
    #[serde(default)]
    priority: Vec<String>,
    #[serde(default)]
    pools: BTreeMap<String, RawPool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPool {
    members: Vec<RawMember>,
    overflow_after: String,
    description: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMember {
    kind: String,
    #[serde(default)]
    tier: u32,
}

/// Several kinds taken as one, cheapest first (`pools:`): a lease of the pool waits in every member's line and takes
/// any free slot among the members that are up at once, the lowest tier first (`Engine::eligible`). Tiers and
/// `overflow_after` decide when a member that's down is woken (`Engine::wake_rule`).
#[derive(Debug, Clone, PartialEq)]
pub struct Pool {
    pub name: String,
    pub description: Option<String>,
    /// Lowest tier first.
    pub members: Vec<Member>,
    pub overflow_after: SignedDuration,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    pub kind: String,
    pub tier: u32,
}

/// At most this many members in a pool (a lease of it waits in each one's line).
pub const MAX_POOL: usize = 16;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawKind {
    slots: Option<u32>,
    per: Option<String>,
    ttl: Option<String>,
    max_ttl: Option<String>,
    idle: Option<String>,
    stalled_after: Option<String>,
    #[serde(default)]
    approval: bool,
    max_per_holder: Option<u32>,
    stuck_after: Option<String>,
    events: Option<String>,
    payload: Option<RawPayload>,
    description: Option<String>,
    admit: Option<crate::admit::RawAdmit>,
    extra_capacity: Option<ExtraCapacity>,
    alert: Option<RawAlert>,
    alert_wait_after: Option<String>,
    idle_after: Option<String>,
    signals: Option<String>,
    start_down: Option<String>,
    up_when_node_back: Option<String>,
    wakeable: Option<bool>,
    #[serde(default)]
    applier: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAlert {
    wait: String,
    count: u32,
    within: String,
}

/// When a kind's real waits say it needs more room: `count` waits of `wait` or longer `within` a window, waits behind
/// a holder that sat idle not counted. Then the authority publishes `lease.slow` on the `capacity` channel, once, and
/// `lease.ok` when it clears.
#[derive(Debug, Clone, PartialEq)]
pub struct Alert {
    pub wait: SignedDuration,
    pub count: u32,
    pub within: SignedDuration,
}

/// What one more slot of a kind would cost, so queue figures can say what removing the bottleneck costs:
/// `{per_hour: 0.45, currency: EUR, what: "a second build VM"}`.
#[derive(Debug, Clone, PartialEq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields, rename_all(serialize = "camelCase"))]
pub struct ExtraCapacity {
    pub per_hour: f64,
    pub currency: String,
    pub what: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPayload {
    #[serde(default)]
    required: Vec<String>,
    #[serde(default)]
    fields: BTreeMap<String, String>,
    #[serde(default)]
    others: bool,
}

/// What a lease's payload must look like: a JSON object of short strings.
#[derive(Debug, Clone, Default)]
pub struct PayloadRule {
    pub required: Vec<String>,
    /// Each named field's value must match its pattern (anywhere, unless the pattern anchors itself).
    pub fields: BTreeMap<String, Regex>,
    /// Fields not named in `fields` are allowed.
    pub others: bool,
}

#[derive(Debug, Clone)]
pub struct Kind {
    pub name: String,
    pub description: Option<String>,
    /// At most this many held at once; None: no limit.
    pub slots: Option<u32>,
    /// Slots are counted per value of this payload field: a lock per named thing (one Terraform component, one
    /// database). Leases with different values never wait for each other. None: one count for the whole kind.
    pub per: Option<String>,
    /// A script's lease's limit (and a session's under `ttl: session`, when it passes `--ttl`).
    pub ttl: SignedDuration,
    pub max_ttl: SignedDuration,
    /// `ttl: session`: a session's lease has no TTL and lasts while its session works (the file's header).
    pub session_long: bool,
    pub idle: SignedDuration,
    /// Under `ttl: session`: a session blocked on the person this long loses its lease.
    pub stalled_after: SignedDuration,
    /// The access policy decides each new payload (`write` on `service:leases/<kind>/<key>`), asking the person when
    /// it says ask.
    pub approval: bool,
    pub max_per_holder: Option<u32>,
    /// Someone waiting this long means the queue is stuck (default: the kind's ttl).
    pub stuck_after: SignedDuration,
    /// The channel that gets `lease.started` and `lease.ended` events; None: no events.
    pub events: Option<String>,
    /// None: the kind takes no payload.
    pub payload: Option<PayloadRule>,
    /// Start a lease only while this machine has room (`admit.rs`); None: slots alone decide.
    pub admit: Option<crate::admit::Admit>,
    pub extra_capacity: Option<ExtraCapacity>,
    pub alert: Option<Alert>,
    /// `lease.queue`: someone has waited this long for a slot (tripped), and then no one has (cleared). The signal to
    /// bring a paused build box back.
    pub alert_wait_after: Option<SignedDuration>,
    /// `lease.idle`: this long with no holder and no one waiting or asking (tripped), and then someone takes or asks
    /// for a slot (cleared). The signal that a build box can be paused. Never while the kind is marked down: its idle
    /// time starts when it's marked up.
    pub idle_after: Option<SignedDuration>,
    /// The channel `lease.queue` and `lease.idle` go to (default `capacity`, where `lease.slow` goes).
    pub signals: String,
    /// Marked down with this reason when the authority first sees the kind (a box that has no server yet). After
    /// that the stored up or down state wins, so a reload never undoes a `kind up`.
    pub start_down: Option<String>,
    /// The Fleetlayer node on the kind's machine: while the kind is marked down, its node going quiet and then
    /// reporting again (a fresh `capacity.host` reading) marks it up, whoever started the box.
    pub up_when_node_back: Option<String>,
    /// false: nothing starts this kind's machine on `lease.queue` (an always-on server that a memory gate or a person
    /// marks down and only they mark up). While it's down, a pool wakes past it to the next tier instead of waiting for
    /// it, and it gets no pool `lease.queue` of its own. Default true.
    pub wakeable: bool,
    /// Who applies its leases (`<tab>@<node>` patterns): the service that acts on them (a mail filter's runner). Only
    /// it may say which payload values it takes and report whether a lease was applied.
    pub applier: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Settings {
    pub kinds: BTreeMap<String, Kind>,
    /// Who may ask to go ahead of everyone waiting (`priority:`): `<tab>@<node>` patterns, `*` any characters.
    pub priority: Vec<String>,
    pub pools: BTreeMap<String, Pool>,
}

impl Settings {
    /// The pool a kind belongs to with its tier, if `pool` names it.
    pub fn tier_in(&self, pool: &str, kind: &str) -> Option<u32> {
        self.pools.get(pool)?.members.iter().find(|m| m.kind == kind).map(|m| m.tier)
    }

    /// Whether `caller` may ask for a priority place in line.
    pub fn may_jump(&self, caller: &str) -> bool {
        self.priority.iter().any(|p| glob(p, caller))
    }
}

/// `*` matches any characters; everything else matches itself, the whole value.
fn glob(pattern: &str, value: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == value;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !value.starts_with(first) || !value[first.len()..].ends_with(last) || value.len() < first.len() + last.len() {
        return false;
    }
    let mut rest = &value[first.len()..value.len() - last.len()];
    for p in &parts[1..parts.len() - 1] {
        match rest.find(p) {
            Some(i) => rest = &rest[i + p.len()..],
            None => return false,
        }
    }
    true
}

/// A kind's name, a payload field's name: lower case, digits, `-`, `_` and `.`, so it's safe in an access target.
pub fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.'))
        && s.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
}

/// `30m`, `2h`, `1h30m`, `1d`: at least a minute.
pub fn parse_duration(s: &str) -> Result<SignedDuration, String> {
    let s = s.trim();
    if s.is_empty() {
        return Err("an empty duration".into());
    }
    let mut total: i64 = 0;
    let mut digits = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        let unit = match c {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            'd' => 86_400,
            'w' => 604_800,
            _ => return Err(format!("'{s}' isn't a duration: use s, m, h, d or w, as in 30m, 2h or 1h30m")),
        };
        let n: i64 = digits.parse().map_err(|_| format!("'{s}' isn't a duration: a number goes before each unit"))?;
        digits.clear();
        total = n.checked_mul(unit).and_then(|v| total.checked_add(v)).ok_or_else(|| format!("'{s}' is too long"))?;
    }
    if !digits.is_empty() {
        return Err(format!("'{s}' needs a unit after its last number (s, m, h, d or w)"));
    }
    if total < 60 {
        return Err(format!("'{s}' is shorter than a minute"));
    }
    Ok(SignedDuration::from_secs(total))
}

/// Read a settings file's text, reporting every problem at once, one per line.
pub fn parse(text: &str) -> Result<Settings, String> {
    if text.trim().is_empty() {
        return Ok(Settings::default());
    }
    let file: File = yaml_serde::from_str(text).map_err(|e| e.to_string())?;
    let mut problems = vec![];
    let mut kinds = BTreeMap::new();
    for (name, raw) in file.kinds {
        match kind(&name, raw) {
            Ok(k) => {
                kinds.insert(name, k);
            }
            Err(e) => problems.push(format!("kind '{name}': {e}")),
        }
    }
    for p in &file.priority {
        if !p.contains('@') || p.chars().any(char::is_control) || p.len() > 200 {
            problems.push(format!("priority: '{p}' isn't a <tab>@<node> pattern"));
        }
    }
    let mut pools = BTreeMap::new();
    for (name, raw) in file.pools {
        match pool(&name, raw, &kinds) {
            Ok(p) => {
                pools.insert(name, p);
            }
            Err(e) => problems.push(format!("pool '{name}': {e}")),
        }
    }
    if !problems.is_empty() {
        return Err(problems.join("\n"));
    }
    Ok(Settings { kinds, priority: file.priority, pools })
}

fn pool(name: &str, raw: RawPool, kinds: &BTreeMap<String, Kind>) -> Result<Pool, String> {
    if !valid_name(name) {
        return Err("a pool's name is lower-case letters, digits, '-', '_' and '.', at most 64".into());
    }
    if kinds.contains_key(name) {
        return Err("a kind has this name too: a pool's name is used wherever a kind's is".into());
    }
    if raw.members.is_empty() || raw.members.len() > MAX_POOL {
        return Err(format!("members: one to {MAX_POOL} kinds"));
    }
    let overflow_after = parse_duration(&raw.overflow_after).map_err(|e| format!("overflow_after: {e}"))?;
    let mut members: Vec<Member> = vec![];
    for m in raw.members {
        let Some(k) = kinds.get(&m.kind) else {
            return Err(format!("no kind is called '{}'", m.kind));
        };
        if k.approval {
            return Err(format!("{} needs approval: a pool's members can't", m.kind));
        }
        if k.payload.is_some() {
            return Err(format!("{} takes a payload: a pool's members can't", m.kind));
        }
        if members.iter().any(|o| o.kind == m.kind) {
            return Err(format!("{} is named twice", m.kind));
        }
        members.push(Member { kind: m.kind, tier: m.tier });
    }
    members.sort_by_key(|m| m.tier);
    Ok(Pool { name: name.to_string(), description: raw.description, members, overflow_after })
}

fn kind(name: &str, raw: RawKind) -> Result<Kind, String> {
    if !valid_name(name) {
        return Err("a kind's name is lower-case letters, digits, '-', '_' and '.', at most 64".into());
    }
    let dur = |v: &Option<String>, d: SignedDuration, what: &str| match v {
        Some(s) => parse_duration(s).map_err(|e| format!("{what}: {e}")),
        None => Ok(d),
    };
    let session_long = raw.ttl.as_deref() == Some("session");
    let ttl = if session_long { DEFAULT_TTL } else { dur(&raw.ttl, DEFAULT_TTL, "ttl")? };
    if session_long && raw.slots.is_some() {
        return Err(
            "ttl: session is for kinds without slots: a slot held while its session rests keeps everyone else \
                    waiting (idle is what frees it)"
                .into(),
        );
    }
    if raw.stalled_after.is_some() && !session_long {
        return Err("stalled_after: only for a kind with ttl: session".into());
    }
    let stalled_after = dur(&raw.stalled_after, DEFAULT_STALLED_AFTER, "stalled_after")?;
    let max_ttl = dur(&raw.max_ttl, DEFAULT_MAX_TTL.max(ttl), "max_ttl")?;
    if ttl > max_ttl {
        return Err("ttl is longer than max_ttl".into());
    }
    let idle = dur(&raw.idle, DEFAULT_IDLE, "idle")?;
    let stuck_after = dur(&raw.stuck_after, ttl, "stuck_after")?;
    if raw.slots == Some(0) {
        return Err("slots: at least 1 (leave it out for no limit)".into());
    }
    if raw.max_per_holder == Some(0) {
        return Err("max_per_holder: at least 1".into());
    }
    if let Some(ch) = &raw.events
        && (ch.is_empty()
            || ch.len() > 64
            || !ch.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
    {
        return Err(format!("events: '{ch}' isn't a channel name"));
    }
    let payload = match raw.payload {
        None => None,
        Some(p) => {
            let mut fields = BTreeMap::new();
            for (f, pattern) in p.fields {
                if !valid_name(&f) {
                    return Err(format!("payload field '{f}': lower-case letters, digits, '-', '_' and '.'"));
                }
                // The whole value must match, so a pattern can't be met by a fragment of a longer value.
                let re = Regex::new(&format!("^(?:{pattern})$")).map_err(|e| format!("payload field '{f}': {e}"))?;
                fields.insert(f, re);
            }
            for r in &p.required {
                if !fields.contains_key(r) && !p.others {
                    return Err(format!("payload: '{r}' is required but isn't one of its fields"));
                }
            }
            Some(PayloadRule { required: p.required, fields, others: p.others })
        }
    };
    if let Some(per) = &raw.per {
        if raw.slots.is_none() {
            return Err(format!("per: '{per}' counts slots, so it needs slots"));
        }
        if !payload.as_ref().is_some_and(|p| p.required.contains(per)) {
            return Err(format!("per: '{per}' must be one of the payload's required fields"));
        }
        // A pattern keeps what names one thing tight: without one, any text would be a lock of its own
        if !payload.as_ref().is_some_and(|p| p.fields.contains_key(per)) {
            return Err(format!("per: '{per}' needs a pattern under payload.fields"));
        }
    }
    if raw.approval && payload.is_none() {
        return Err("approval needs a payload: the person approves each payload once".into());
    }
    let admit = raw.admit.map(crate::admit::admit).transpose()?;
    if let Some(x) = &raw.extra_capacity {
        if !(x.per_hour.is_finite() && x.per_hour >= 0.0) {
            return Err("extra_capacity.per_hour: a cost of zero or more".into());
        }
        if x.currency.len() != 3 || !x.currency.chars().all(|c| c.is_ascii_uppercase()) {
            return Err(format!(
                "extra_capacity.currency: a three-letter code such as EUR or USD, not '{}'",
                x.currency
            ));
        }
        if x.what.trim().is_empty() || x.what.chars().count() > 120 || x.what.chars().any(hidden) {
            return Err("extra_capacity.what: what the extra slot would be, in up to 120 characters".into());
        }
    }
    let alert = match raw.alert {
        None => None,
        Some(a) => {
            let wait = parse_duration(&a.wait).map_err(|e| format!("alert.wait: {e}"))?;
            let within = parse_duration(&a.within).map_err(|e| format!("alert.within: {e}"))?;
            if a.count == 0 || within <= wait {
                return Err(
                    "alert: count of at least 1, and within longer than wait (wait: 10m, count: 3, within: 1h)".into(),
                );
            }
            Some(Alert { wait, count: a.count, within })
        }
    };
    let after = |field: &str, v: Option<String>| -> Result<Option<SignedDuration>, String> {
        v.map(|v| parse_duration(&v).map_err(|e| format!("{field}: {e}"))).transpose()
    };
    let alert_wait_after = after("alert_wait_after", raw.alert_wait_after)?;
    let idle_after = after("idle_after", raw.idle_after)?;
    let signals = raw.signals.unwrap_or_else(|| "capacity".into());
    if signals.is_empty()
        || signals.len() > 64
        || !signals.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        return Err(format!("signals: a channel name (letters, digits, '.', '-', '_'), not '{signals}'"));
    }
    if admit.is_some() && raw.slots.is_none() {
        return Err("admit decides when a slot may start, so it needs slots".into());
    }
    if let Some(a) = raw.applier.iter().find(|a| !a.contains('@') || a.chars().any(char::is_control)) {
        return Err(format!("applier: a `<tab>@<node>` pattern, not '{a}'"));
    }
    if !raw.applier.is_empty() && payload.is_none() {
        return Err("applier: only a kind that takes a payload has anything to apply".into());
    }
    Ok(Kind {
        name: name.to_string(),
        description: raw.description,
        slots: raw.slots,
        per: raw.per,
        ttl,
        max_ttl,
        session_long,
        idle,
        stalled_after,
        approval: raw.approval,
        max_per_holder: raw.max_per_holder,
        stuck_after,
        events: raw.events,
        payload,
        admit,
        extra_capacity: raw.extra_capacity,
        alert,
        alert_wait_after,
        idle_after,
        signals,
        start_down: raw.start_down.map(|r| r.trim().to_string()).filter(|r| !r.is_empty()),
        up_when_node_back: raw
            .up_when_node_back
            .map(|n| crate::admit::node_name(&n, "up_when_node_back"))
            .transpose()?,
        wakeable: raw.wakeable.unwrap_or(true),
        applier: raw.applier,
    })
}

impl Kind {
    /// Whether `caller` applies this kind's leases.
    pub fn applied_by(&self, caller: &str) -> bool {
        self.applier.iter().any(|p| glob(p, caller))
    }

    /// What a lease's slots are counted against: the value of its `per` field, or None for the whole kind.
    pub fn group_of(&self, payload: Option<&serde_json::Value>) -> Option<String> {
        let per = self.per.as_ref()?;
        payload.and_then(|p| p.get(per)).and_then(|v| v.as_str()).map(normalise)
    }

    /// Check a payload against the kind's rule; the canonical payload (keys sorted) on success.
    pub fn check_payload(&self, payload: Option<&serde_json::Value>) -> Result<Option<serde_json::Value>, String> {
        let Some(rule) = &self.payload else {
            return match payload {
                None | Some(serde_json::Value::Null) => Ok(None),
                Some(_) => Err(format!("{} takes no payload", self.name)),
            };
        };
        let Some(serde_json::Value::Object(map)) = payload else {
            return Err(format!(
                "{} needs a payload: a JSON object with {}",
                self.name,
                if rule.required.is_empty() { "its fields".to_string() } else { rule.required.join(", ") }
            ));
        };
        let mut out = serde_json::Map::new();
        // Keys in sorted order, so the same payload always has the same key, whatever order it was written in.
        let mut keys: Vec<&String> = map.keys().collect();
        keys.sort();
        for k in keys {
            let v = &map[k];
            let Some(s) = v.as_str() else {
                return Err(format!("payload field '{k}' must be a string"));
            };
            if let Some(c) = s.chars().find(|c| hidden(*c)) {
                return Err(format!(
                    "payload field '{k}' holds a control or invisible character (U+{:04X}): the person must see all of it",
                    c as u32
                ));
            }
            // The field a kind counts `per` names one thing in one spelling: `Racks//US/` is `racks/us`
            let normal_value;
            let (s, v) = if self.per.as_deref() == Some(k.as_str()) {
                normal_value = serde_json::Value::String(normalise(s));
                (normal_value.as_str().unwrap_or_default(), &normal_value)
            } else {
                (s, v)
            };
            match rule.fields.get(k) {
                Some(re) if !re.is_match(s) => {
                    return Err(format!("payload field '{k}' doesn't match {}", re.as_str()));
                }
                None if !rule.others => {
                    let known: Vec<&str> = rule.fields.keys().map(String::as_str).collect();
                    return Err(format!("payload field '{k}' isn't one of {}", known.join(", ")));
                }
                _ => {}
            }
            out.insert(k.clone(), v.clone());
        }
        for r in &rule.required {
            if !out.contains_key(r) {
                return Err(format!("the payload needs '{r}'"));
            }
        }
        let v = serde_json::Value::Object(out);
        if v.to_string().len() > MAX_PAYLOAD_BYTES {
            return Err(format!("the payload is longer than {MAX_PAYLOAD_BYTES} bytes"));
        }
        Ok(Some(v))
    }
}

/// One spelling for the thing a `per` field names, so the same thing is always the same lock: trimmed, lower case, and
/// as a path without empty or `.` parts (`./Racks//US/` is `racks/us`).
pub fn normalise(value: &str) -> String {
    value
        .trim()
        .to_lowercase()
        .split('/')
        .map(str::trim)
        .filter(|part| !part.is_empty() && *part != ".")
        .collect::<Vec<_>>()
        .join("/")
}

/// A payload's key: the first 16 hex digits of the SHA-256 of its canonical JSON. Leases with the same key claim the
/// same thing (one Gmail filter), and an approval holds for a key.
pub fn payload_key(payload: &serde_json::Value) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(payload.to_string().as_bytes());
    hex::encode(digest)[..16].to_string()
}
