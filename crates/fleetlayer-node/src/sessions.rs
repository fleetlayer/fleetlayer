//! The node's view of its sessions: what each session-manager and harness plugin reports, merged by session ID, with
//! changes broadcast to whoever watches (the control plane link, `fleetlayer sessions --watch`).

use std::collections::BTreeMap;

use fleetlayer_protocol::acp::{SessionInfo, SessionInfoUpdate};
use fleetlayer_protocol::ext::{
    self, BlockedPrompt, How, PromptKind, SessionEnded, SessionMeta, Status, Turn, TurnCause, meta_key,
};
use fleetlayer_protocol::rpc::RpcError;
use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use tokio::sync::{RwLock, broadcast};

/// How long an ended session stays listed (as not running) before it's dropped.
const KEEP_ENDED: SignedDuration = SignedDuration::from_hours(1);

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub session_id: String,
    /// The session-manager plugin that runs it.
    pub manager: Option<String>,
    /// A harness plugin that can deliver into it through the agent's own channel.
    pub harness_plugin: Option<String>,
    /// The ID its session manager knows it by, when that isn't `session_id`: an unnamed session (`@<address>`) a
    /// harness plugin named (`take_names`). What the node sends the manager (close, keys, screen, terminal).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manager_id: Option<String>,
    pub cwd: Option<String>,
    pub title: Option<String>,
    pub updated_at: Option<Timestamp>,
    pub meta: SessionMeta,
    pub ended: Option<Ended>,
    /// Made from two records (a session manager's unnamed `@<pane>` and a harness's): a harness list that gives it
    /// back a harness it lost is worth a warning.
    #[serde(skip)]
    pub merged: bool,
    /// What its harness plugin says this session supports, when it says so per session: narrower than its role's
    /// `capabilities`, which it then replaces.
    #[serde(skip)]
    pub declared: Option<ext::SessionCapabilities>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Ended {
    pub at: Timestamp,
    pub how: How,
}

/// Whether `node` seals names, as the control plane says (asked at most once a minute, and again on each new link), or
/// as this node last heard when it can't ask: work that stays on this node needs no plane, so it isn't held up.
/// A name worked out while the link is down is the clear one if this node hasn't heard names are sealed; a request that
/// waits for the link with it isn't sent if the plane it links to seals them (`Link::peer_within`, sc-10036).
async fn sealed(node: &crate::Node) -> Result<bool, RpcError> {
    Ok(crate::sealed_names::sealing(node).await.unwrap_or_else(|_| crate::sealed_names::on(node)))
}

impl Session {
    /// The ID to send its session manager.
    pub fn manager_session_id(&self) -> &str {
        self.manager_id.as_deref().unwrap_or(&self.session_id)
    }

    pub fn running(&self) -> bool {
        self.ended.is_none() && self.meta.running.unwrap_or(true)
    }
    pub fn status(&self) -> Status {
        self.meta.status.unwrap_or_default()
    }
    pub fn tab(&self) -> Option<&str> {
        self.meta.tab.as_deref()
    }
    /// Its tab, or its session ID when the tab is reserved or names more than one session (`*`, every session on the
    /// node, and `-`, its shell: sc-11881), before the ID itself is checked.
    fn unchecked_name(&self) -> &str {
        self.tab().filter(|t| !fleetlayer_protocol::ext::reserved_session_tab(t)).unwrap_or(&self.session_id)
    }

    /// The name it acts under (`<name>@<node>`): its tab, or its session ID when it has none or the tab reads like
    /// something else the access policy knows (`person:…`, `plugin:…`: `ext::reserved_tab`), since whoever can rename
    /// a terminal tab chooses that name.
    ///
    /// An ID that itself reads like a reserved name (a harness that let a session choose its ID) goes as
    /// `session-<ID>` with its colons as dashes and a `*` as `star`, which names nothing the policy knows and globs nothing.
    pub fn name(&self) -> std::borrow::Cow<'_, str> {
        use fleetlayer_protocol::ext::reserved_session_tab;
        match self.unchecked_name() {
            n if !reserved_session_tab(n) => n.into(),
            id => format!("session-{}", id.replace(':', "-").replace('*', "star")).into(),
        }
    }
    /// The caller to send the control plane when it acts: its name, or `-` when it has no tab or nothing it could
    /// safely act under (an ID that itself reads like a reserved name; the control plane leaves such a session out).
    pub fn caller(session: Option<&Session>) -> std::borrow::Cow<'_, str> {
        match session {
            Some(s) if s.tab().is_some() && !fleetlayer_protocol::ext::reserved_session_tab(s.unchecked_name()) => {
                s.name()
            }
            _ => "-".into(),
        }
    }
    /// [`Session::caller`] as sent to the control plane by `node`: while names are sealed, a named caller goes as its
    /// session ID, so the plane never reads its tab (sc-9581, step 2b-ii C2). Asks the plane whether names are sealed
    /// first (its answer is kept a minute), so a node that hasn't sealed anything yet doesn't send a tab.
    pub async fn caller_on(node: &crate::Node, session: Option<&Session>) -> Result<String, RpcError> {
        let name = Self::caller(session);
        let generation = node.link.sealed_generation();
        match session {
            Some(s) if name != "-" && sealed(node).await? => Self::sealed_id(s),
            Some(_) if name != "-" => {
                crate::link::named_clear(generation);
                Ok(name.to_string())
            }
            _ => Ok(name.to_string()),
        }
    }
    /// The calling session's name as sent to the control plane by `node`, `-` for none: its [`Session::name`], or its
    /// session ID while names are sealed (as [`Session::caller_on`]).
    pub async fn wire_name(node: &crate::Node, session: Option<&Session>) -> Result<String, RpcError> {
        let generation = node.link.sealed_generation();
        match session {
            Some(s) if sealed(node).await? => Self::sealed_id(s),
            Some(s) => {
                crate::link::named_clear(generation);
                Ok(s.name().to_string())
            }
            None => Ok("-".into()),
        }
    }
    /// A session's ID, to stand for it while names are sealed. One that can't (a pane's `@…`, before its harness has
    /// an ID) is refused: never sent as its tab, which the plane mustn't read, nor as `-`, the node's own user.
    fn sealed_id(s: &Session) -> Result<String, RpcError> {
        crate::sealed_names::wire_id(&s.session_id).map(str::to_string).ok_or_else(|| {
            RpcError::refused(
                "session names are sealed on this fleet, and this session has no session ID yet that the control \
                 control plane can know it by: try again once its agent has started",
            )
        })
    }
    /// What the node can do with it now, as the registry worked it out (nothing for a session that didn't come from
    /// the registry).
    pub fn capabilities(&self) -> ext::SessionCapabilities {
        self.meta.capabilities.clone().unwrap_or_default()
    }
}

/// What changed, for watchers.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum Change {
    /// Everything may have changed: read the whole list again.
    Reset,
    Updated {
        session: Box<Session>,
    },
    Removed {
        session_id: String,
        /// The record didn't go away: it was renamed or merged into this one (an unnamed `@<pane>` session that got
        /// its harness's ID). Watchers drop the old record without calling the session gone.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        renamed_to: Option<String>,
    },
}

/// Which role a plugin reports a session in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Manager,
    Harness,
}

pub struct Registry {
    sessions: RwLock<BTreeMap<String, Session>>,
    /// The session managers that have listed their sessions since the node started (`has_listed`).
    listed_by: std::sync::Mutex<std::collections::HashSet<String>>,
    /// The plugins the node started with that haven't yet listed their sessions or given up (`expect_plugins`). Until
    /// none is left, a harness's names wait: a pane can't be told apart from another manager's session that manager
    /// hasn't listed yet (sc-12206).
    unsettled: std::sync::Mutex<std::collections::HashSet<String>>,
    changes: broadcast::Sender<Change>,
    /// Sessions a session manager can't name (`@<address>`) that a harness plugin named by their address: the unnamed
    /// ID, then the harness's ID and the plugin that said so. A harness whose agent the manager doesn't recognise (Gemini
    /// CLI in herdr) knows its pane from the agent's environment, so the two reports join up.
    aliases: std::sync::Mutex<std::collections::HashMap<String, (String, String)>>,
    /// What the node typed into sessions for people lately, so a message the agent queued can say who sent it (and
    /// which of their messages it is), and a withdraw can take it back out of the queue.
    said: std::sync::Mutex<std::collections::VecDeque<Said>>,
    /// One lock per session for whatever presses keys in it (an answer, a command, a say, an interrupt, send now), so
    /// two never interleave (two interrupts would make Esc Esc, Claude Code's rewind picker).
    keys: std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>>,
    /// Sessions the node just started with a first prompt, until their first turn begins: when it was typed, and how
    /// long a say waits for that turn at most.
    starting: std::sync::Mutex<std::collections::HashMap<String, (Timestamp, std::time::Instant)>>,
    /// Each plugin's roles and the node's own settings, for each session's `meta.capabilities`.
    caps: std::sync::Mutex<CapsContext>,
    /// Per session, the latest permission prompts that ended here (answered, or cleared or taken over by the screen
    /// reading), by id and tool call: a harness plugin that still lists one doesn't bring it back.
    done_prompts: std::sync::Mutex<std::collections::HashMap<String, std::collections::VecDeque<String>>>,
    /// Per session, the dialog the node last answered (its `act::Dialog` id) and when: it stays drawn a moment after
    /// the keys go in, and isn't a new prompt then.
    answered: std::sync::Mutex<std::collections::HashMap<String, (String, std::time::Instant)>>,
    /// Per session manager, the sessions its last list showed more than once (one agent session resumed in two
    /// panes): each one's ID and the addresses it showed at. Reported as a problem until they're down to one.
    duplicates: std::sync::Mutex<BTreeMap<String, Vec<Duplicate>>>,
    /// The node's projects, for each session's `meta.project` (`crate::projects`).
    projects: std::sync::RwLock<std::sync::Arc<crate::projects::Projects>>,
}

/// A session a manager listed more than once: its ID and each address it showed at.
type Duplicate = (String, Vec<String>);

/// How long after an answer the same dialog still on screen is taken for the one answered, not a new showing.
const ANSWER_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// How many ended prompts are remembered per session.
const DONE_PROMPTS: usize = 32;

/// What a session's capabilities are worked out from, besides the session.
#[derive(Default)]
struct CapsContext {
    roles: std::collections::HashMap<String, ext::Roles>,
    /// The slash commands the node allows (`session_commands:`); None: each harness's own list.
    commands: Option<Vec<String>>,
    /// The node gives the sessions it starts Fleetlayer's MCP tools (`mcp_server:`).
    mcp: bool,
    /// The harnesses named in node.yaml (`harnesses:`): offered whether or not their program is found.
    configured: Vec<String>,
}

impl Default for Registry {
    fn default() -> Self {
        Registry {
            sessions: RwLock::default(),
            listed_by: Default::default(),
            unsettled: Default::default(),
            changes: broadcast::channel(1024).0,
            aliases: Default::default(),
            said: Default::default(),
            keys: Default::default(),
            starting: Default::default(),
            caps: Default::default(),
            done_prompts: Default::default(),
            answered: Default::default(),
            duplicates: Default::default(),
            projects: Default::default(),
        }
    }
}

/// A say the node typed into a session for a person.
#[derive(Debug, Clone)]
pub struct Said {
    pub session_id: String,
    /// The text as a queued message shows it ([`crate::plugins::queued_text`]), without spaces: what's matched.
    key: String,
    /// Exactly what was typed.
    pub typed: String,
    /// Who said it (`person:<handle>`).
    pub from: String,
    /// The message's ID on the node (`<person>/<messageId>`), when the device gave one.
    pub id: Option<String>,
    at: Timestamp,
    /// When the node last saw it in the agent's queue: a message seen there just before it shows in the input line
    /// again was put back unanswered, not recalled from the prompt history after its answer.
    queued_seen: Option<Timestamp>,
}

/// How long, and how many of, the node's says are remembered for labelling queued messages.
const SAID_KEEP: SignedDuration = SignedDuration::from_hours(6);
const SAID_MOST: usize = 500;
/// How far apart a say and the queue line of what it typed can be.
const SAID_NEAR: SignedDuration = SignedDuration::from_secs(30);

fn squash(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// A typed prompt this soon after a delivery or an act of the node's is that delivery typed in, not a person.
const SAME_TURN: SignedDuration = SignedDuration::from_secs(10);

/// Take `incoming` as the session's latest turn signal unless it's older, or it's the harness seeing as typed what
/// the node itself just delivered or typed.
fn take_turn(current: &mut Option<Turn>, incoming: Option<Turn>) {
    let Some(new) = incoming else { return };
    if let Some(cur) = current {
        if new.at < cur.at {
            return;
        }
        let typed_echo = new.cause == TurnCause::Person
            && new.detail.as_deref() == Some("typed")
            && cur.cause != TurnCause::Unknown
            && new.at.duration_since(cur.at) < SAME_TURN;
        if typed_echo {
            return;
        }
    }
    *current = Some(new);
}

/// Merge `from`, a session manager's record of an unnamed session (`@<pane>`), into `to`, another record of the same
/// session (the harness's, under its own ID). Both halves are kept: the manager, the ID it knows the session by, the
/// tab, address and status from `from`; the harness plugin, its channel (`deliverable`), prompt and background work
/// from `to`. Whichever order the two arrived in, the merged record can still be delivered to through the harness.
fn merge_unnamed(to: &mut Session, mut from: Session, manager_id: Option<String>) {
    to.manager = from.manager.take().or(to.manager.take());
    to.manager_id = manager_id;
    to.cwd = from.cwd.take().or(to.cwd.take());
    to.title = from.title.take().or(to.title.take());
    to.updated_at = from.updated_at.or(to.updated_at);
    let (prompt, background, deliverable, turn, harness, queued) = (
        to.meta.prompt.take(),
        to.meta.background.take(),
        to.meta.deliverable,
        to.meta.turn.take(),
        to.meta.harness.take(),
        to.meta.queued.take(),
    );
    let forms = to.meta.forms.take();
    let model = to.meta.model.take();
    to.meta = from.meta;
    to.meta.forms = to.meta.forms.take().or(forms);
    to.meta.model = model;
    take_turn(&mut to.meta.turn, turn);
    if to.harness_plugin.is_some() {
        (to.meta.prompt, to.meta.background, to.meta.deliverable) = (prompt, background, deliverable);
        to.meta.queued = queued;
    } else {
        to.meta.deliverable = to.meta.deliverable.or(deliverable);
    }
    to.meta.harness = to.meta.harness.take().or(harness);
    to.meta.named = Some(true);
    to.ended = from.ended;
    to.merged = true;
}

/// Whether two records say they run different agents (each names its harness, and they differ).
fn other_agents(a: &Session, b: &Session) -> bool {
    a.meta.harness.as_deref().is_some_and(|x| b.meta.harness.as_deref().is_some_and(|y| x != y))
}

/// The pane a harness session runs in when its harness can't say (Codex's agent runs in a daemon that doesn't know
/// the pane), found only when nothing else could be meant: exactly one unnamed session of the same harness in the
/// same folder, and exactly one session of that harness without an address in that folder in the plugin's list.
/// Anything less certain stays apart: a wrong join would send a person's words to another agent.
fn only_pane(
    info: &SessionInfo,
    meta: &SessionMeta,
    list: &[SessionInfo],
    sessions: &BTreeMap<String, Session>,
    aliases: &std::collections::HashMap<String, (String, String)>,
) -> Option<String> {
    let harness = meta.harness.as_deref()?;
    let folder =
        |c: &Option<String>| c.as_deref().map(|c| c.trim_end_matches('/').to_string()).filter(|c| !c.is_empty());
    let cwd = folder(&info.cwd)?;
    let alike = list
        .iter()
        .filter(|i| !i.session_id.starts_with('@') && folder(&i.cwd).as_deref() == Some(cwd.as_str()))
        .filter(|i| {
            let m = meta_of(i);
            m.harness.as_deref() == Some(harness) && m.address.is_none()
        })
        .count();
    if alike != 1 {
        return None;
    }
    // A thread named after its tab (a start names it so) is never another tab's: after a restart of the node, a
    // start's new thread in the same folder took the pane of a session whose thread wasn't listed (sc-12674).
    let named = info.title.as_deref().filter(|t| !t.is_empty());
    let mut panes = sessions.values().filter(|s| {
        s.session_id.starts_with('@')
            && s.meta.harness.as_deref() == Some(harness)
            && folder(&s.cwd).as_deref() == Some(cwd.as_str())
            && s.running()
            && aliases.get(&s.session_id).is_none_or(|(to, _)| to == &info.session_id)
            && named.is_none_or(|n| s.tab().is_none_or(|t| t == n))
    });
    let pane = panes.next()?;
    if panes.next().is_some() {
        return None;
    }
    pane.meta.address.clone()
}

/// A prompt's tool with its kind and what it acts on, from the same table as the timeline's
/// ([`fleetlayer_timeline::tool_kind`]), so an app reads `kind` whatever the harness calls its tools. What the harness
/// plugin set itself is kept.
fn kind_of(t: &mut ext::PromptTool) {
    let k = fleetlayer_timeline::tool_kind(&t.name, &t.input);
    t.kind = t.kind.take().or_else(|| Some(k.kind.name().to_string()));
    t.command = t.command.take().or(k.command);
    t.file = t.file.take().or(k.file);
    t.url = t.url.take().or(k.url);
    t.mcp = t.mcp.take().or(k.mcp.map(|m| ext::PromptMcpTool { server: m.server, tool: m.tool }));
    if t.description.is_none() {
        t.description = ["description", "reason"]
            .iter()
            .find_map(|k| t.input.get(*k).and_then(|v| v.as_str()).filter(|d| !d.is_empty()).map(str::to_string));
    }
}

/// Who an alias came from besides a harness plugin's own names: a session manager's rename, a start's join.
fn manager_alias(owner: &str) -> bool {
    owner.starts_with("renamed:") || owner.starts_with("start:")
}

fn meta_of(info: &SessionInfo) -> SessionMeta {
    ext::get_meta(info.meta.as_ref(), meta_key::SESSION).ok().flatten().unwrap_or_default()
}

impl Registry {
    pub fn subscribe(&self) -> broadcast::Receiver<Change> {
        self.changes.subscribe()
    }

    pub async fn all(&self) -> Vec<Session> {
        self.sessions.read().await.values().cloned().map(|s| self.finish(s)).collect()
    }

    pub async fn get(&self, id: &str) -> Option<Session> {
        self.sessions.read().await.get(id).cloned().map(|s| self.finish(s))
    }
    /// Send session `id` as it is again to whoever follows the changes (a restart that ended, `restart.rs`).
    pub async fn resend(&self, id: &str) {
        if let Some(s) = self.sessions.read().await.get(id).cloned() {
            self.emit(Change::Updated { session: Box::new(s) });
        }
    }

    fn emit(&self, c: Change) {
        let c = match c {
            Change::Updated { session } => Change::Updated { session: Box::new(self.finish(*session)) },
            c => c,
        };
        let _ = self.changes.send(c);
    }

    /// The node's settings that a session's capabilities depend on.
    pub fn configure(&self, commands: Option<Vec<String>>, mcp: bool) {
        let mut c = self.caps.lock().expect("caps");
        (c.commands, c.mcp) = (commands, mcp);
    }

    /// The harnesses node.yaml names (`harnesses:`), which are offered even when their program isn't found.
    pub fn configure_harnesses(&self, names: Vec<String>) {
        self.caps.lock().expect("caps").configured = names;
    }

    /// A plugin's roles as it last declared them, for the capabilities of the sessions it runs or speaks for. Roles
    /// that changed (a plugin upgraded) change those sessions' capabilities though nothing else about them did, so
    /// watchers read the whole list again.
    /// The harnesses a start here may name: those this node's plugins speak for (and whether each runs its sessions
    /// with no terminal), and those a session manager starts by name itself (herdr's agent kinds), each marked when
    /// its program isn't installed here and node.yaml doesn't name it (New Session doesn't offer those). A harness
    /// plugin's entry wins over a manager's of the same name.
    pub fn harnesses(&self) -> Vec<fleetlayer_protocol::link::HarnessInfo> {
        self.harnesses_found(&installed)
    }

    fn harnesses_found(&self, found: &dyn Fn(&str) -> bool) -> Vec<fleetlayer_protocol::link::HarnessInfo> {
        let c = self.caps.lock().expect("caps");
        let mut out: Vec<fleetlayer_protocol::link::HarnessInfo> = c
            .roles
            .values()
            .filter_map(|r| r.harness.as_ref())
            .flat_map(|h| {
                h.harnesses.iter().map(|n| fleetlayer_protocol::link::HarnessInfo {
                    name: n.clone(),
                    no_terminal: h.hosts,
                    ..Default::default()
                })
            })
            .collect();
        let launched = c.roles.values().filter_map(|r| r.session_manager.as_ref()).flat_map(|m| m.harnesses.iter());
        for name in launched {
            // A manager lists every kind it knows, installed here or not.
            let here = c.configured.iter().any(|n| n == name) || found(name);
            if !out.iter().any(|h| &h.name == name) {
                out.push(fleetlayer_protocol::link::HarnessInfo {
                    name: name.clone(),
                    not_installed: !here,
                    ..Default::default()
                });
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out.dedup_by(|a, b| a.name == b.name);
        out
    }

    /// The node's projects (`projects:`), which every session's `meta.project` is worked out from.
    pub fn set_projects(&self, p: crate::projects::Projects) {
        *self.projects.write().expect("projects") = std::sync::Arc::new(p);
        self.emit(Change::Reset);
    }

    pub fn projects(&self) -> std::sync::Arc<crate::projects::Projects> {
        self.projects.read().expect("projects").clone()
    }

    /// Whether session manager `plugin` shows sessions under project headings (its role says `groups`).
    pub fn manager_groups(&self, plugin: &str) -> bool {
        self.caps
            .lock()
            .expect("caps")
            .roles
            .get(plugin)
            .and_then(|r| r.session_manager.as_ref())
            .is_some_and(|m| m.groups)
    }

    /// Put a session under `project` (`None`: back to its folder's), as the person chose with `fleetlayer session
    /// project`. It replaces a choice made in its session manager, which hears the new one (`crate::projects::push`).
    pub async fn choose_project(&self, session_id: &str, project: Option<&str>) -> std::io::Result<bool> {
        let mut sessions = self.sessions.write().await;
        let Some(s) = sessions.get_mut(session_id) else { return Ok(false) };
        self.projects().choose(session_id, project)?;
        s.meta.chosen_project = None;
        let session = Box::new(s.clone());
        drop(sessions);
        self.emit(Change::Updated { session });
        Ok(true)
    }

    pub fn set_roles(&self, plugin: &str, roles: ext::Roles) {
        let old = self.caps.lock().expect("caps").roles.insert(plugin.to_string(), roles.clone());
        if old.is_some_and(|old| old != roles) {
            self.emit(Change::Reset);
        }
    }

    /// The session as everything outside the registry sees it: with what the node can do with it now
    /// ([`crate::capabilities`]), whatever a plugin put there replaced.
    fn finish(&self, mut s: Session) -> Session {
        let c = self.caps.lock().expect("caps");
        let harness = s.meta.harness.as_deref();
        let role = |p: &Option<String>| p.as_deref().and_then(|p| c.roles.get(p));
        let mut plugin =
            crate::capabilities::speaking(role(&s.harness_plugin).and_then(|r| r.harness.as_ref()), harness).cloned();
        if let (Some(p), Some(d)) = (plugin.as_mut(), s.declared.as_ref()) {
            p.capabilities = Some(d.clone());
        }
        let manager = role(&s.manager).and_then(|r| r.session_manager.as_ref());
        let mut caps = crate::capabilities::compute(harness, plugin.as_ref(), manager, c.commands.as_deref(), c.mcp);
        if plugin.is_none() {
            caps.missing_plugin = crate::capabilities::missing_plugin(harness, |h| {
                c.roles.values().any(|r| r.harness.as_ref().is_some_and(|r| r.harnesses.iter().any(|x| x == h)))
            });
        }
        s.meta.capabilities = Some(caps);
        // A project the person picked in the manager counts only from a manager that shows groups.
        let in_manager = s.meta.chosen_project.clone().flatten().filter(|_| manager.is_some_and(|m| m.groups));
        drop(c);
        let projects = self.projects();
        // A pick in the manager becomes the person's latest choice, which a folder rule never overrides.
        if let Some(p) = in_manager.as_deref() {
            projects.picked(&s.session_id, p);
        }
        s.meta.project = projects.of(&s.session_id, s.meta.tab.as_deref(), s.cwd.as_deref());
        if let Some(Some(p)) = s.meta.prompt.as_mut()
            && let Some(t) = p.tool.as_mut()
        {
            kind_of(t);
        }
        s
    }

    /// The ID a session goes by: a harness's own for an unnamed one it named.
    fn named(&self, id: &str) -> String {
        if !id.starts_with('@') {
            return id.to_string();
        }
        self.aliases.lock().expect("aliases").get(id).map(|(real, _)| real.clone()).unwrap_or_else(|| id.to_string())
    }

    /// Take a harness plugin's names for unnamed sessions (its entries that carry an address), and move each unnamed
    /// session listed so far to its real ID.
    fn take_names(&self, plugin: &str, list: &[SessionInfo], sessions: &mut BTreeMap<String, Session>) {
        // While the node starts, a manager that hasn't listed yet may run the session this harness names: Orca's chat,
        // the one unnamed pane in a folder, took a herdr tab's session that herdr hadn't listed yet (sc-12206).
        if self.settling() {
            return;
        }
        let mut aliases = self.aliases.lock().expect("aliases");
        // This plugin's names are found again from its list, except a join made by folder (`only_pane`): once made,
        // its pane is part of the session and can't be found again, so it's kept while the session is listed and
        // still joined to that pane. Dropped, herdr's next list split the pane off again (sc-12674).
        aliases.retain(|pane, (to, p)| {
            p != plugin
                || (list.iter().any(|i| &i.session_id == to)
                    && sessions.get(to.as_str()).is_some_and(|s| s.manager_id.as_deref() == Some(pane.as_str())))
        });
        for info in list {
            let meta = meta_of(info);
            if info.session_id.starts_with('@') {
                continue;
            }
            let Some(address) = meta.address.clone().or_else(|| only_pane(info, &meta, list, sessions, &aliases))
            else {
                continue;
            };
            let unnamed = format!("@{address}");
            // Never another harness's session: not a pane the manager says runs another agent, and not an ID another
            // harness plugin already reports.
            let harness = meta.harness.as_deref();
            let other_agent =
                |s: &Session| s.meta.harness.as_deref().is_some_and(|h| harness.is_some_and(|mine| mine != h));
            // Nor a session another manager already runs (a herdr tab listed under the harness's own ID), whether the
            // pane came from the harness's address or the folder: Orca's chat in a folder where herdr ran Claude Code
            // took that tab's name and its messages (sc-12206). One joined to this same pane before stays joined.
            let other_manager = |s: &Session| s.manager.is_some() && s.manager_id.as_deref() != Some(unnamed.as_str());
            if sessions.get(&unnamed).is_some_and(other_agent)
                || sessions.get(&info.session_id).is_some_and(|s| {
                    other_agent(s) || other_manager(s) || s.harness_plugin.as_deref().is_some_and(|p| p != plugin)
                })
            {
                continue;
            }
            aliases.insert(unnamed.clone(), (info.session_id.clone(), plugin.to_string()));
            let Some(mut from) = sessions.remove(&unnamed) else { continue };
            match sessions.get_mut(&info.session_id) {
                Some(to) => merge_unnamed(to, from, Some(unnamed.clone())),
                None => {
                    from.manager_id = Some(std::mem::replace(&mut from.session_id, info.session_id.clone()));
                    from.meta.named = Some(true);
                    from.merged = true;
                    sessions.insert(info.session_id.clone(), from);
                }
            }
        }
    }

    /// A plugin's full list: sessions it no longer lists are dropped from its role (and dropped entirely when no
    /// plugin reports them), except ended ones, which stay listed for a while. Answers, for a harness's list, the
    /// sessions the node listed already without this harness's channel that the list gave it back.
    /// Whether the session manager `plugin` (any one, for none) has listed its sessions since the node started.
    pub fn has_listed(&self, plugin: Option<&str>) -> bool {
        let listed = self.listed_by.lock().unwrap_or_else(|e| e.into_inner());
        plugin.map_or(!listed.is_empty(), |p| listed.contains(p))
    }

    /// The plugins the node starts with: a harness's names wait until each has listed its sessions or given up
    /// ([`Registry::plugin_settled`]).
    pub fn expect_plugins(&self, names: impl IntoIterator<Item = String>) {
        self.unsettled.lock().unwrap_or_else(|e| e.into_inner()).extend(names);
    }

    /// Plugin `plugin` listed its sessions, or stopped before it could. True when it was the last one the node waited
    /// for: the harnesses' names can be taken now.
    pub fn plugin_settled(&self, plugin: &str) -> bool {
        let mut u = self.unsettled.lock().unwrap_or_else(|e| e.into_inner());
        u.remove(plugin) && u.is_empty()
    }

    fn settling(&self) -> bool {
        !self.unsettled.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    pub async fn replace(&self, plugin: &str, role: Role, mut list: Vec<SessionInfo>) -> Vec<String> {
        if role == Role::Manager {
            self.note_duplicates(plugin, &list);
            self.listed_by.lock().unwrap_or_else(|e| e.into_inner()).insert(plugin.to_string());
        }
        let mut repaired = vec![];
        let now = Timestamp::now();
        let mut sessions = self.sessions.write().await;
        self.prune_aliases(&sessions);
        // For a manager's list: the ID it used for each entry, where an alias names it otherwise.
        let mut manager_ids: std::collections::HashMap<String, String> = Default::default();
        if role == Role::Manager {
            // A session the manager lists under its real ID needs no rename or join of its own any more.
            let real: std::collections::HashSet<&str> =
                list.iter().map(|i| i.session_id.as_str()).filter(|i| !i.starts_with('@')).collect();
            self.aliases
                .lock()
                .expect("aliases")
                .retain(|_, (to, owner)| !(manager_alias(owner) && real.contains(to.as_str())));
        }
        match role {
            Role::Manager => list.iter_mut().for_each(|i| {
                let named = self.named(&i.session_id);
                if named != i.session_id {
                    manager_ids.insert(named.clone(), std::mem::replace(&mut i.session_id, named));
                }
            }),
            Role::Harness => self.take_names(plugin, &list, &mut sessions),
        }
        let listed: std::collections::HashSet<String> = list.iter().map(|i| i.session_id.clone()).collect();
        for info in list {
            let meta = meta_of(&info);
            let entry = sessions.entry(info.session_id.clone()).or_insert_with(|| Session {
                session_id: info.session_id.clone(),
                manager: None,
                harness_plugin: None,
                manager_id: None,
                cwd: None,
                title: None,
                updated_at: None,
                meta: SessionMeta::default(),
                ended: None,
                merged: false,
                declared: None,
            });
            match role {
                Role::Manager => {
                    entry.manager = Some(plugin.into());
                    entry.manager_id = manager_ids.get(&info.session_id).cloned();
                    entry.cwd = info.cwd.or(entry.cwd.take());
                    entry.title = info.title.or(entry.title.take());
                    entry.updated_at = info.updated_at.or(entry.updated_at);
                    let deliverable = entry.meta.deliverable;
                    // What the harness reports (a blocked prompt, background work) isn't the manager's to replace.
                    let (prompt, background, queued) =
                        (entry.meta.prompt.take(), entry.meta.background.take(), entry.meta.queued.take());
                    let model = entry.meta.model.take();
                    let mut turn = entry.meta.turn.take();
                    take_turn(&mut turn, meta.turn.clone());
                    // The input line is the node's own reading (`crate::input`), never the manager's.
                    let input = entry.meta.input.take();
                    let (left_says, resolved_says) = (entry.meta.left_says.take(), entry.meta.resolved_says.take());
                    // Forms are the node's plugins' (`crate::forms`), never the manager's.
                    let forms = entry.meta.forms.take();
                    entry.meta = meta;
                    entry.meta.forms = forms;
                    entry.meta.turn = turn;
                    entry.meta.input = input;
                    (entry.meta.left_says, entry.meta.resolved_says) = (left_says, resolved_says);
                    if entry.meta.named == Some(false) && !entry.session_id.starts_with('@') {
                        entry.meta.named = Some(true); // a harness named it (`take_names`)
                    }
                    // Whether the session can take a message through its harness is the harness's to say.
                    entry.meta.deliverable = if entry.harness_plugin.is_some() {
                        deliverable
                    } else {
                        entry.meta.deliverable.or(deliverable)
                    };
                    entry.meta.prompt = prompt;
                    startup_blocks(entry);
                    entry.meta.background = background;
                    entry.meta.queued = queued;
                    entry.meta.model = model;
                    entry.ended = None;
                }
                Role::Harness => {
                    // A session another harness plugin reports, or that its manager says runs another agent, isn't
                    // this plugin's to claim.
                    let other_plugin = entry.harness_plugin.as_deref().is_some_and(|p| p != plugin);
                    let other_agent = meta.harness.as_deref().is_some_and(|h| {
                        entry.meta.harness.as_deref().is_some_and(|known| known != h)
                            && (entry.manager.is_some() || entry.harness_plugin.is_some())
                    });
                    if other_plugin || other_agent {
                        tracing::warn!(session = %info.session_id, "{plugin} lists a session another harness has");
                        continue;
                    }
                    // The harness plugin knows this session (its transcript, its prompts) whether or not it has a
                    // channel into it; one without (`deliverable: false`) answers a delivery with NO_CHANNEL, and the
                    // node types the message in.
                    if entry.merged && entry.harness_plugin.is_none() {
                        repaired.push(info.session_id.clone());
                    }
                    entry.harness_plugin = Some(plugin.to_string());
                    entry.declared = meta.capabilities.clone();
                    entry.meta.deliverable = meta.deliverable;
                    // The harness's list is the whole truth about its prompt: absent there means none now (but a
                    // prompt the screen backs stays, and one that ended here doesn't come back).
                    let listed = meta.prompt.clone().flatten().filter(|p| !self.prompt_ended(&info.session_id, p));
                    entry.meta.prompt = Some(over_screen_prompt(entry.meta.blocked_prompt(), listed));
                    if meta.background.is_some() {
                        entry.meta.background = meta.background.clone();
                    }
                    if let Some(mut q) = meta.queued.clone() {
                        self.label_queued(&info.session_id, &mut q);
                        entry.meta.queued = Some(q);
                    }
                    if meta.model.is_some() {
                        entry.meta.model = meta.model.clone();
                    }
                    take_turn(&mut entry.meta.turn, meta.turn.clone());
                    entry.meta.started_at = meta.started_at.or(entry.meta.started_at);
                    let (plugin_says, harness) = (meta.restart_needed.clone(), entry.meta.harness.as_deref());
                    entry.meta.restart_needed =
                        crate::restart_needed::reasons(plugin_says, entry.meta.started_at, harness);
                    if entry.manager.is_none() {
                        entry.cwd = info.cwd.or(entry.cwd.take());
                        entry.meta.harness = meta.harness.or(entry.meta.harness.take());
                        // No session manager to say (a Codex thread no pane is known to show): the harness's word.
                        if meta.status.is_some() && meta.status != entry.meta.status {
                            entry.meta.status = meta.status;
                            entry.meta.status_changed_at = Some(Timestamp::now());
                        }
                        entry.title = info.title.or(entry.title.take());
                        // A session its plugin runs with no terminal (an ACP agent's) is named by the plugin, and
                        // the plugin says it runs: a resumed one runs again, under its old ID.
                        entry.meta.tab = meta.tab.or(entry.meta.tab.take());
                        if meta.running == Some(true) {
                            entry.meta.running = Some(true);
                            entry.ended = None;
                        }
                    }
                }
            }
        }
        sessions.retain(|id, s| {
            if listed.contains(id) {
                return true;
            }
            match role {
                Role::Manager if s.manager.as_deref() == Some(plugin) && s.ended.is_none() => s.manager = None,
                Role::Harness if s.harness_plugin.as_deref() == Some(plugin) => {
                    s.harness_plugin = None;
                    s.meta.deliverable = None;
                    s.meta.prompt = None;
                    s.meta.queued = None;
                }
                _ => {}
            }
            let recently_ended = s.ended.as_ref().is_some_and(|e| now.duration_since(e.at) < KEEP_ENDED);
            if s.manager.is_some() || s.harness_plugin.is_some() || recently_ended {
                return true;
            }
            // A question outlives its session: kept, ended, while a plugin's form waits on it.
            if s.meta.forms.is_some() {
                if s.ended.is_none() {
                    s.ended = Some(Ended { at: now, how: How::TabClosed });
                    s.meta.running = Some(false);
                }
                return true;
            }
            false
        });
        self.prune_aliases(&sessions);
        sessions.values_mut().for_each(settle_refused);
        drop(sessions);
        self.emit(Change::Reset);
        repaired
    }

    /// The sessions a manager's list shows more than once: two live copies of one agent session, both writing to its
    /// transcript (one resumed in a new tab while herdr revived it in the old one, sc-8012). Only one of them is
    /// listed here, so they're kept to be reported until the manager lists the session once again.
    fn note_duplicates(&self, plugin: &str, list: &[SessionInfo]) {
        let mut at: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for i in list.iter().filter(|i| !i.session_id.starts_with('@')) {
            let address = meta_of(i).address.unwrap_or_else(|| "?".into());
            at.entry(i.session_id.as_str()).or_default().push(address);
        }
        let twice: Vec<Duplicate> =
            at.into_iter().filter(|(_, a)| a.len() > 1).map(|(id, a)| (id.to_string(), a)).collect();
        let mut d = self.duplicates.lock().expect("duplicates");
        if twice.is_empty() {
            d.remove(plugin);
            return;
        }
        if d.get(plugin) != Some(&twice) {
            for (id, a) in &twice {
                tracing::warn!(session = %id, at = ?a, "{plugin} lists one session in {} places", a.len());
            }
        }
        d.insert(plugin.to_string(), twice);
    }

    /// A problem line for each session running twice, for the node's health.
    pub fn duplicate_problems(&self) -> Vec<String> {
        let d = self.duplicates.lock().expect("duplicates");
        d.iter()
            .flat_map(|(plugin, list)| {
                list.iter().map(move |(id, at)| {
                    format!(
                        "session {id} runs {} times at once ({plugin}: {}), all on one transcript: close all but one",
                        at.len(),
                        at.join(", ")
                    )
                })
            })
            .collect()
    }

    /// Forget the names of sessions that aren't running here (missing, or ended), so an agent started later in the
    /// same pane isn't taken for them.
    fn prune_aliases(&self, sessions: &BTreeMap<String, Session>) {
        self.aliases
            .lock()
            .expect("aliases")
            .retain(|_, (real, _)| sessions.get(real).is_some_and(|s| s.ended.is_none()));
    }

    /// A plugin stopped: forget what only it reported, and the names it gave or that were given to its panes (a
    /// restarted session manager may number its panes again).
    pub async fn plugin_gone(&self, plugin: &str) {
        let mut sessions = self.sessions.write().await;
        let (renamed, start) = (format!("renamed:{plugin}"), format!("start:{plugin}"));
        self.aliases.lock().expect("aliases").retain(|_, (_, o)| *o != plugin && *o != renamed && *o != start);
        sessions.retain(|_, s| {
            if s.manager.as_deref() == Some(plugin) {
                s.manager = None;
            }
            // Its questions go with it: an answer would have nobody to take it.
            s.meta.forms = crate::forms::merged(s.meta.forms.take(), plugin, vec![]);
            if s.harness_plugin.as_deref() == Some(plugin) {
                s.harness_plugin = None;
                s.meta.deliverable = None;
                s.meta.queued = None;
            }
            // Another plugin's questions stay: a session manager that restarts lists the session again, and the
            // questions with it (they used to go until the node restarted, and Needs you lost them).
            if s.manager.is_none() && s.harness_plugin.is_none() && s.ended.is_none() && s.meta.forms.is_some() {
                s.ended = Some(Ended { at: Timestamp::now(), how: How::TabClosed });
                s.meta.running = Some(false);
            }
            s.manager.is_some() || s.harness_plugin.is_some() || s.ended.is_some()
        });
        drop(sessions);
        self.emit(Change::Reset);
    }

    /// A `session_info_update`. Returns false when the session is unknown and has too little to list (the caller
    /// then reads the plugin's list again).
    pub async fn update(&self, plugin: &str, session_id: &str, u: &SessionInfoUpdate) -> bool {
        let meta: SessionMeta = ext::get_meta(u.meta.as_ref(), meta_key::SESSION).ok().flatten().unwrap_or_default();
        let session_id = &self.named(session_id);
        let mut sessions = self.sessions.write().await;
        let s = match sessions.get_mut(session_id) {
            Some(s) => s,
            None if meta.harness.is_some() && meta.address.is_some() => {
                sessions.entry(session_id.into()).or_insert_with(|| Session {
                    session_id: session_id.into(),
                    manager: Some(plugin.into()),
                    harness_plugin: None,
                    manager_id: None,
                    cwd: None,
                    title: None,
                    updated_at: None,
                    meta: SessionMeta::default(),
                    ended: None,
                    merged: false,
                    declared: None,
                })
            }
            None => return false,
        };
        let mut meta = meta;
        if let Some(q) = meta.queued.as_mut() {
            self.label_queued(session_id, q);
        }
        // What the session supports is its harness plugin's to say; the node works out the rest (`finish`).
        if let Some(c) = meta.capabilities.take()
            && s.harness_plugin.as_deref() == Some(plugin)
        {
            s.declared = Some(c);
        }
        let mut incoming = meta.turn.take();
        // The harness saying a person typed, while a start the node made waits for its first prompt's turn: that's the
        // first prompt going in, and the start's own turn (who started it) stays.
        let start_echo =
            incoming.as_ref().is_some_and(|t| t.cause == TurnCause::Person && t.detail.as_deref() == Some("typed"))
                && s.meta.turn.as_ref().is_some_and(|t| t.detail.as_deref() == Some("start"))
                && self.starting(session_id).is_some();
        if start_echo {
            incoming = None;
        }
        if let Some(p) = meta.prompt.take() {
            // A prompt that ended here isn't brought back by a plugin that still reports it: no change.
            if !p.as_ref().is_some_and(|p| self.prompt_ended(session_id, p)) {
                meta.prompt = Some(over_screen_prompt(s.meta.blocked_prompt(), p));
            }
        }
        s.meta.merge(&meta);
        startup_blocks(s);
        settle_refused(s);
        take_turn(&mut s.meta.turn, incoming);
        if u.title.is_some() {
            s.title = u.title.clone();
        }
        if u.updated_at.is_some() {
            s.updated_at = u.updated_at;
        }
        let session = Box::new(s.clone());
        drop(sessions);
        self.emit(Change::Updated { session });
        true
    }

    /// The node started session `session_id` and typed its first prompt at `since`: a say waits for that prompt's
    /// turn to begin, for `cap` at most (a start whose turn never begins doesn't hold says up for good).
    pub fn note_starting(&self, session_id: &str, since: Timestamp, cap: std::time::Duration) {
        let mut starting = self.starting.lock().expect("starting");
        let now = std::time::Instant::now();
        starting.retain(|_, (_, until)| *until > now);
        starting.insert(session_id.to_string(), (since, now + cap));
    }

    /// The first prompt's turn began, or the start gave up on it.
    pub fn started(&self, session_id: &str) {
        self.starting.lock().expect("starting").remove(session_id);
    }

    /// When session `session_id`'s first prompt was typed and until when a say waits for its turn, while it may still
    /// be on its way in.
    pub fn starting(&self, session_id: &str) -> Option<(Timestamp, std::time::Instant)> {
        let starting = self.starting.lock().expect("starting");
        starting.get(session_id).copied().filter(|(_, until)| *until > std::time::Instant::now())
    }

    /// A message to session `session_id` was refused while it waits on its person (`deliver::refusal`): counted on its
    /// meta, so the deck, the phone and the dashboard show others are waiting on this prompt.
    pub async fn note_refused(&self, session_id: &str, from: &str) {
        let mut sessions = self.sessions.write().await;
        let Some(s) = sessions.get_mut(session_id) else { return };
        let count = s.meta.refused_while_blocked.as_ref().map_or(0, |r| r.count) + 1;
        s.meta.refused_while_blocked =
            Some(ext::RefusedWhileBlocked { count, last_from: from.to_string(), last_at: Timestamp::now() });
        let session = Box::new(s.clone());
        drop(sessions);
        self.emit(Change::Updated { session });
    }

    /// What session `session_id`'s input line holds, as the node just read it (`crate::input`). Changes it only when it
    /// changed, so a reading that's the same as the last sends nothing.
    pub async fn set_input(&self, session_id: &str, input: ext::InputState) {
        let mut sessions = self.sessions.write().await;
        let Some(s) = sessions.get_mut(session_id) else { return };
        if s.meta.input == Some(input) {
            return;
        }
        s.meta.input = Some(input);
        let session = Box::new(s.clone());
        drop(sessions);
        self.emit(Change::Updated { session });
    }

    /// Session `session_id`'s held and lately resolved messages (`crate::says`), sent only when they changed.
    pub async fn set_says(&self, session_id: &str, left: Vec<ext::LeftSay>, resolved: Vec<ext::ResolvedSay>) {
        let mut sessions = self.sessions.write().await;
        let Some(s) = sessions.get_mut(session_id) else { return };
        let (left, resolved) = ((!left.is_empty()).then_some(left), (!resolved.is_empty()).then_some(resolved));
        if s.meta.left_says == left && s.meta.resolved_says == resolved {
            return;
        }
        (s.meta.left_says, s.meta.resolved_says) = (left, resolved);
        let session = Box::new(s.clone());
        drop(sessions);
        self.emit(Change::Updated { session });
    }

    /// Session `session_id`'s forms from plugin `plugin`, replacing what it put there before (`crate::forms`). False
    /// when there's no such session.
    /// Plugin `plugin`'s forms on session `session_id`. A session this node doesn't list (it ended before the node
    /// restarted) is listed again, ended, under `tab`, when there are forms to show and the session managers have
    /// listed their sessions since the node started (before that, it may be one they're about to list): a question
    /// outlives its session.
    pub async fn set_forms(
        &self,
        session_id: &str,
        plugin: &str,
        forms: Vec<fleetlayer_protocol::forms::Form>,
        tab: Option<&str>,
    ) -> Result<(), String> {
        let session_id = &self.named(session_id);
        let mut sessions = self.sessions.write().await;
        if !sessions.contains_key(session_id)
            && !forms.is_empty()
            && let Some(tab) = tab
            && self.has_listed(None)
        {
            sessions.insert(session_id.clone(), crate::forms::ended_for_questions(session_id, tab));
            tracing::info!(session = %session_id, %tab, %plugin, "listed again, ended, for its questions");
        }
        let Some(s) = sessions.get_mut(session_id) else { return Err(format!("no session {session_id} here")) };
        // A form's ID is its own plugin's: another plugin's form of the same ID would take its answers.
        if let Some(f) =
            s.meta.forms.iter().flatten().find(|f| f.plugin != plugin && forms.iter().any(|n| n.id == f.id))
        {
            return Err(format!("form {} is plugin {}'s", f.id, f.plugin));
        }
        let forms = crate::forms::merged(s.meta.forms.clone(), plugin, forms);
        if s.meta.forms == forms {
            return Ok(());
        }
        s.meta.forms = forms;
        let session = Box::new(s.clone());
        drop(sessions);
        self.emit(Change::Updated { session });
        Ok(())
    }

    /// The lock for pressing keys in session `session_id`.
    pub fn keys_lock(&self, session_id: &str) -> std::sync::Arc<tokio::sync::Mutex<()>> {
        let mut keys = self.keys.lock().expect("keys");
        // Locks nobody holds or waits for can go, so the map doesn't grow with every session ever seen.
        if keys.len() > 256 {
            keys.retain(|_, l| std::sync::Arc::strong_count(l) > 1);
        }
        keys.entry(session_id.to_string()).or_default().clone()
    }

    /// The node typed `typed` into session `session_id` for `from` (`person:<handle>`), as message `id` when its
    /// device gave one; `shown` is the text as a queued message shows it ([`crate::plugins::queued_text`]). If the
    /// agent queues it, the queued message names them. A message typed again (put back in the queue) keeps one record.
    pub fn note_said(&self, session_id: &str, shown: &str, typed: &str, from: &str, id: Option<&str>) {
        let mut said = self.said.lock().expect("said");
        let now = Timestamp::now();
        said.retain(|s| now.duration_since(s.at) < SAID_KEEP && (id.is_none() || s.id.as_deref() != id));
        said.push_back(Said {
            session_id: session_id.into(),
            key: squash(shown),
            typed: typed.into(),
            from: from.into(),
            id: id.map(str::to_string),
            at: now,
            queued_seen: None,
        });
        while said.len() > SAID_MOST {
            said.pop_front();
        }
    }

    /// The newest message (its ID and what was typed) the node typed into session `session_id` for a person in the last
    /// `within`, whose text `matches` holds for: which of their messages Claude Code put back in its input line. With
    /// `queued_within`, only one the node saw in the agent's queue that recently.
    pub fn said_back(
        &self,
        session_id: &str,
        within: SignedDuration,
        queued_within: Option<SignedDuration>,
        matches: impl Fn(&str) -> bool,
    ) -> Option<(String, String)> {
        let now = Timestamp::now();
        let queued = |s: &Said| match queued_within {
            Some(w) => s.queued_seen.is_some_and(|t| now.duration_since(t) < w),
            None => true,
        };
        self.said.lock().expect("said").iter().rev().find_map(|s| {
            let id = s.id.as_ref()?;
            (s.session_id == session_id
                && s.from.starts_with("person:")
                && now.duration_since(s.at) < within
                && queued(s)
                && matches(&s.typed))
            .then(|| (id.clone(), s.typed.clone()))
        })
    }

    /// Whether the node typed message `id` into session `session_id` (and still remembers it).
    pub fn has_said(&self, session_id: &str, id: &str) -> bool {
        self.said.lock().expect("said").iter().any(|s| s.session_id == session_id && s.id.as_deref() == Some(id))
    }

    /// Forget message `id`'s say (it was taken back out of the queue).
    pub fn forget_said(&self, id: &str) {
        self.said.lock().expect("said").retain(|s| s.id.as_deref() != Some(id));
    }

    /// The node's say behind each of a session's queued messages, in the same order, or None for one it didn't type
    /// (typed in the terminal). A message matches a say of the same text (as queued, or as typed) queued within
    /// [`SAID_NEAR`] of it, each say at most once, oldest first: a terminal "ok" is never the person's "ok" from an
    /// hour ago.
    pub fn said_for(&self, session_id: &str, queued: &[ext::QueuedMessage]) -> Vec<Option<Said>> {
        let said = self.said.lock().expect("said");
        let mut used = vec![false; said.len()];
        queued
            .iter()
            .map(|q| {
                let text = squash(&q.text);
                let near = |s: &Said| q.at.duration_since(s.at).abs() <= SAID_NEAR;
                let i = said.iter().enumerate().position(|(i, s)| {
                    !used[i] && s.session_id == session_id && (s.key == text || squash(&s.typed) == text) && near(s)
                })?;
                used[i] = true;
                Some(said[i].clone())
            })
            .collect()
    }

    /// Name who sent each queued message the node typed, and which of their messages it is.
    fn label_queued(&self, session_id: &str, queued: &mut [ext::QueuedMessage]) {
        let said = self.said_for(session_id, queued);
        let seen: Vec<&str> = said.iter().flatten().filter_map(|s| s.id.as_deref()).collect();
        let now = Timestamp::now();
        for s in self.said.lock().expect("said").iter_mut() {
            if s.session_id == session_id && s.id.as_deref().is_some_and(|id| seen.contains(&id)) {
                s.queued_seen = Some(now);
            }
        }
        for (q, said) in queued.iter_mut().zip(said) {
            if q.from.is_none()
                && let Some(said) = said
            {
                q.message_id = said.id.as_deref().and_then(|id| id.split_once('/')).map(|(_, m)| m.to_string());
                q.from = Some(said.from);
            }
        }
    }

    /// Something the node did that starts a turn in session `session_id`: a delivery, an act typed in for someone.
    pub async fn note_turn(&self, session_id: &str, turn: Turn) {
        let mut sessions = self.sessions.write().await;
        let Some(s) = sessions.get_mut(session_id) else { return };
        let before = s.meta.turn.clone();
        take_turn(&mut s.meta.turn, Some(turn));
        if s.meta.turn == before {
            return;
        }
        let session = Box::new(s.clone());
        drop(sessions);
        self.emit(Change::Updated { session });
    }

    /// The permission prompt read off session `session_id`'s screen (`act::screen_tick`): written only while the
    /// session's prompt is still `expected` (the one the read started from), so one cleared or replaced meanwhile
    /// isn't brought back. No prompt, or one from the screen: it shows the screen's (a new showing replaces it). A
    /// hook's that doesn't know its call: the screen's takes its place, as the screen's (a plugin's clear doesn't take
    /// it). A hook's that knows its call, for that same call: bound to this showing (it takes the showing's id, so an
    /// answer checks the dialog), with who asks and the warning. Returns the id of the prompt that showing is now bound
    /// to, if any.
    pub async fn set_screen_prompt(
        &self,
        session_id: &str,
        expected: Option<&str>,
        prompt: Option<BlockedPrompt>,
        dialog: &crate::act::Dialog,
    ) -> Option<String> {
        let mut sessions = self.sessions.write().await;
        let s = sessions.get_mut(session_id)?;
        let now = s.meta.blocked_prompt();
        if now.map(|p| p.id.as_str()) != expected {
            return None;
        }
        let new = prompt?;
        let next = match now {
            None => new,
            Some(old) if old.kind != PromptKind::Permission => return None,
            // The same showing: what the screen reads that the prompt doesn't have yet.
            Some(old) if old.id == new.id => {
                let mut p = old.clone();
                p.asked_by = p.asked_by.or(new.asked_by);
                p.warning = p.warning.or(new.warning);
                if p.options.is_empty() {
                    (p.options, p.options_from) = (new.options, new.options_from);
                }
                if p == *old {
                    return Some(p.id);
                }
                p
            }
            // The screen's own, or a hook's that can't say its call: the dialog on screen now takes its place.
            Some(old) if old.source == "screen" || old.tool_use_id.is_none() => {
                let old = old.clone();
                self.end_prompt(session_id, &old);
                new
            }
            // A hook's that knows its call, and the dialog asks for that call: bound to this showing (answers check
            // the dialog by its id), with the menu, who asks and the warning from the screen.
            // (Never one already bound to another showing: what it asks may not be what that dialog asks.)
            Some(old) if !old.id.starts_with(crate::act::SCREEN_ID) && dialog.same_call(old) => {
                let old = old.clone();
                self.end_prompt(session_id, &old);
                let mut p = old;
                p.id = new.id;
                p.options = new.options;
                p.options_from = new.options_from;
                p.asked_by = p.asked_by.or(new.asked_by);
                p.warning = p.warning.or(new.warning);
                p
            }
            Some(_) => return None,
        };
        let id = next.id.clone();
        s.meta.prompt = Some(Some(next));
        let session = Box::new(s.clone());
        drop(sessions);
        self.emit(Change::Updated { session });
        Some(id)
    }

    /// Remember that prompt `p` of session `session_id` ended here (by its id and its tool call).
    fn end_prompt(&self, session_id: &str, p: &BlockedPrompt) {
        let mut done = self.done_prompts.lock().expect("done prompts");
        let list = done.entry(session_id.to_string()).or_default();
        list.extend([Some(p.id.clone()), p.tool_use_id.clone()].into_iter().flatten());
        while list.len() > DONE_PROMPTS {
            list.pop_front();
        }
    }

    /// Whether prompt `p` of session `session_id` ended here already.
    fn prompt_ended(&self, session_id: &str, p: &BlockedPrompt) -> bool {
        let done = self.done_prompts.lock().expect("done prompts");
        done.get(session_id)
            .is_some_and(|l| l.iter().any(|d| *d == p.id || p.tool_use_id.as_deref() == Some(d.as_str())))
    }

    /// The node answered session `session_id`'s permission prompt `prompt_id`: it ends here, so the next dialog on
    /// screen (the same command asked again, even) is a new prompt with a new id.
    pub async fn answered_prompt(&self, session_id: &str, prompt_id: &str) {
        let mut sessions = self.sessions.write().await;
        let Some(s) = sessions.get_mut(session_id) else { return };
        let Some(now) = s.meta.blocked_prompt().filter(|p| p.id == prompt_id).cloned() else { return };
        self.end_prompt(session_id, &now);
        if let Some((dialog, _)) = now.id.rsplit_once('-').filter(|_| now.id.starts_with(crate::act::SCREEN_ID)) {
            let mut a = self.answered.lock().expect("answered");
            a.retain(|_, (_, at)| at.elapsed() < ANSWER_GRACE);
            a.insert(session_id.to_string(), (dialog.to_string(), std::time::Instant::now()));
        }
        s.meta.prompt = Some(None);
        let session = Box::new(s.clone());
        drop(sessions);
        self.emit(Change::Updated { session });
    }

    /// Whether the node answered dialog `dialog` (an `act::Dialog` id) of session `session_id` a moment ago: still on
    /// screen then, it's the one answered on its way out, not a new prompt.
    pub fn just_answered(&self, session_id: &str, dialog: &str) -> bool {
        let a = self.answered.lock().expect("answered");
        a.get(session_id).is_some_and(|(d, at)| d == dialog && at.elapsed() < ANSWER_GRACE)
    }

    /// The screen no longer shows session `session_id`'s screen prompt: cleared, if it's still `expected` and still
    /// the screen's.
    /// Show a start-up screen read off the terminal (`act::read_startup`) as the session's prompt, if its prompt is
    /// still `expected` (none, or one read off the screen before).
    pub async fn set_startup_prompt(&self, session_id: &str, expected: Option<&str>, p: BlockedPrompt) {
        let mut sessions = self.sessions.write().await;
        let Some(s) = sessions.get_mut(session_id) else { return };
        let now = s.meta.blocked_prompt();
        if now.map(|p| p.id.as_str()) != expected || now.is_some_and(|n| n.source != "screen") {
            return;
        }
        if let Some(old) = now.cloned() {
            self.end_prompt(session_id, &old);
        }
        s.meta.prompt = Some(Some(p));
        startup_blocks(s);
        let session = Box::new(s.clone());
        drop(sessions);
        self.emit(Change::Updated { session });
    }

    pub async fn clear_screen_prompt(&self, session_id: &str, expected: Option<&str>) {
        let mut sessions = self.sessions.write().await;
        let Some(s) = sessions.get_mut(session_id) else { return };
        let Some(now) = s.meta.blocked_prompt() else { return };
        if Some(now.id.as_str()) != expected || now.source != "screen" {
            return;
        }
        let now = now.clone();
        self.end_prompt(session_id, &now);
        s.meta.prompt = Some(None);
        // Blocked only by its start-up screen (`startup_blocks`): idle, as its manager said, until it works.
        if now.kind == PromptKind::Startup && s.meta.harness.as_deref().is_some_and(|h| h != "claude") {
            set_status(s, Status::Idle);
        }
        let session = Box::new(s.clone());
        drop(sessions);
        self.emit(Change::Updated { session });
    }

    /// The options of the prompt `prompt_id` a session is blocked on, read from elsewhere (its screen).
    pub async fn set_prompt_options(
        &self,
        session_id: &str,
        prompt_id: &str,
        options: Vec<fleetlayer_protocol::ext::PromptOption>,
        from: &str,
    ) {
        let mut sessions = self.sessions.write().await;
        let Some(s) = sessions.get_mut(session_id) else { return };
        let Some(Some(p)) = s.meta.prompt.as_mut() else { return };
        if p.id != prompt_id {
            return;
        }
        p.options = options;
        p.options_from = Some(from.into());
        let session = Box::new(s.clone());
        drop(sessions);
        self.emit(Change::Updated { session });
    }

    pub async fn ended(&self, e: &SessionEnded) {
        let id = self.named(&e.session_id);
        let mut sessions = self.sessions.write().await;
        let Some(s) = sessions.get_mut(&id) else { return };
        // Whatever starts in its pane next is another session.
        self.aliases.lock().expect("aliases").retain(|_, (to, _)| *to != id);
        self.done_prompts.lock().expect("done prompts").remove(&id);
        s.ended = Some(Ended { at: e.at, how: e.how.clone() });
        s.meta.running = Some(false);
        if let How::AgentExited { final_status: Some(st), .. } = &e.how {
            s.meta.status = Some(*st);
        }
        let session = Box::new(s.clone());
        drop(sessions);
        self.emit(Change::Updated { session });
    }

    /// Session manager `plugin` says its session `from` is now `to`: an unnamed one (`@<pane>`) that got its harness's
    /// ID, or a session that took a new ID in the same pane (Claude Code's `/clear`). When a harness plugin listed `to`
    /// already, the two records merge, keeping both halves (`merge_unnamed`), unless they say they run different
    /// agents. The session didn't go away, so watchers hear it was renamed, not removed.
    pub async fn renamed(&self, plugin: &str, from: &str, to: &str) {
        if from == to {
            return;
        }
        let mut sessions = self.sessions.write().await;
        // Never onto a record of another agent: checked before anything changes, aliases included.
        if let (Some(s), Some(other)) = (sessions.get(from), sessions.get(to))
            && other_agents(s, other)
        {
            tracing::warn!(from, to, "{plugin} renamed a session onto one that runs another agent; left as it was");
            return;
        }
        {
            let mut aliases = self.aliases.lock().expect("aliases");
            // Names that led to `from` lead to `to` now; a list the manager took before it knew the name still lands
            // on the named session.
            for v in aliases.values_mut() {
                if v.0 == from {
                    v.0 = to.to_string();
                }
            }
            if from.starts_with('@') {
                aliases.insert(from.into(), (to.into(), format!("renamed:{plugin}")));
            }
        }
        let Some(mut s) = sessions.remove(from) else { return };
        let merged = match sessions.remove(to) {
            Some(mut harness) => {
                merge_unnamed(&mut harness, s, None);
                harness
            }
            None => {
                s.session_id = to.into();
                s.manager_id = None;
                s.meta.named = Some(true);
                s
            }
        };
        let session = Box::new(merged.clone());
        sessions.insert(to.into(), merged);
        drop(sessions);
        self.emit(Change::Removed { session_id: from.into(), renamed_to: Some(to.into()) });
        self.emit(Change::Updated { session });
    }

    /// The unnamed session `unnamed` (`@<pane>`) of session manager `manager` is the harness's session `id`, as the
    /// start that opened the pane found out (the harness listed it under its own ID before the manager tied the pane
    /// to it). The two records merge now, and the manager's later lists by the unnamed ID land on `id` until it lists
    /// it by its real ID. Refused (false) when `id` has a session manager already or runs another agent.
    /// Another name for session `id`, given by whoever started it (`owner`): what a session the node started calls
    /// itself where its agent passes no ID of its own (Codex's MCP server, `FLEETLAYER_SESSION_ID`).
    pub fn alias(&self, name: &str, id: &str, owner: &str) {
        if name.starts_with('@') && name != id {
            self.aliases.lock().expect("aliases").insert(name.into(), (id.into(), owner.into()));
        }
    }

    pub async fn join(&self, manager: &str, unnamed: &str, id: &str) -> bool {
        if !unnamed.starts_with('@') || unnamed == id {
            return false;
        }
        let mut sessions = self.sessions.write().await;
        let Some(target) = sessions.get(id) else { return false };
        if target.manager.is_some() || target.ended.is_some() {
            return false;
        }
        if sessions.get(unnamed).is_some_and(|from| other_agents(from, target)) {
            return false;
        }
        let mut to = sessions.remove(id).expect("checked");
        self.aliases.lock().expect("aliases").insert(unnamed.into(), (id.into(), format!("start:{manager}")));
        let from = sessions.remove(unnamed);
        let moved = from.is_some();
        if let Some(from) = from {
            merge_unnamed(&mut to, from, Some(unnamed.into()));
        }
        let session = Box::new(to.clone());
        sessions.insert(id.into(), to);
        drop(sessions);
        if moved {
            self.emit(Change::Removed { session_id: unnamed.into(), renamed_to: Some(id.into()) });
        }
        self.emit(Change::Updated { session });
        true
    }

    /// Running sessions matching a human address (`tab`), the name a session acts under ([`Session::name`]: an
    /// escaped ID comes back to its session, sc-10071) or a session ID.
    pub async fn find(&self, name: &str) -> Vec<Session> {
        let named = self.named(name);
        let sessions = self.sessions.read().await;
        if let Some(s) = sessions.get(&named) {
            return vec![self.finish(s.clone())];
        }
        sessions
            .values()
            .filter(|s| s.running() && (s.tab() == Some(name) || s.name() == name))
            .cloned()
            .map(|s| self.finish(s))
            .collect()
    }

    /// The running session at a session manager's address.
    pub async fn by_address(&self, address: &str) -> Option<Session> {
        let sessions = self.sessions.read().await;
        sessions
            .values()
            .find(|s| s.running() && s.meta.address.as_deref() == Some(address))
            .cloned()
            .map(|s| self.finish(s))
    }
}

/// A session at a start-up screen (its prompt read off the screen) waits for its person: blocked, though its manager
/// may see an agent idle at a menu (Codex's hooks review, Gemini CLI's sign-in).
fn startup_blocks(s: &mut Session) {
    let shown = s.meta.blocked_prompt().filter(|p| p.kind == PromptKind::Startup && p.source == "screen").map(|p| p.at);
    if let Some(at) = shown
        && s.meta.status != Some(Status::Blocked)
    {
        // Since the screen was read: the same on every refresh of its manager's list.
        s.meta.status = Some(Status::Blocked);
        s.meta.status_changed_at = Some(at);
    }
}

fn set_status(s: &mut Session, status: Status) {
    if s.meta.status != Some(status) {
        s.meta.status = Some(status);
        s.meta.status_changed_at = Some(Timestamp::now());
    }
}

/// A session no longer waiting on its person: the count of messages refused meanwhile goes.
fn settle_refused(s: &mut Session) {
    if s.meta.refused_while_blocked.is_some()
        && s.meta.status != Some(Status::Blocked)
        && s.meta.blocked_prompt().is_none()
    {
        s.meta.refused_while_blocked = None;
    }
}

/// A harness plugin's prompt update, against the prompt the session shows now. A prompt bound to a showing on screen
/// (its id `screen-…`) keeps that id while the plugin reports the same dialog: a plugin's clear doesn't take one the
/// screen backs alone (`source: "screen"`; the screen reading does, when the dialog goes), nor does a hook's prompt
/// that can't say its call. A hook's prompt that knows its call, for the same tool, is that same dialog: it takes the
/// showing's id (an answer on its way still lands) and what the screen read (its menu, who asks, its warning), and
/// from then on that call's end clears it.
fn over_screen_prompt(now: Option<&BlockedPrompt>, incoming: Option<BlockedPrompt>) -> Option<BlockedPrompt> {
    let Some(old) = now.filter(|p| p.id.starts_with(crate::act::SCREEN_ID)) else { return incoming };
    let Some(mut new) = incoming else { return (old.source == "screen").then(|| old.clone()) };
    if new.kind != PromptKind::Permission || !same_tool(old, &new) {
        return Some(new);
    }
    match (&old.tool_use_id, &new.tool_use_id) {
        (_, None) => return Some(old.clone()),
        (Some(a), Some(b)) if a == b => return Some(old.clone()),
        (Some(_), Some(_)) => return Some(new),
        (None, Some(_)) => {}
    }
    new.id = old.id.clone();
    new.at = old.at;
    if new.options.is_empty() {
        new.options = old.options.clone();
        new.options_from = old.options_from.clone();
    }
    new.asked_by = new.asked_by.or_else(|| old.asked_by.clone());
    new.warning = new.warning.or_else(|| old.warning.clone());
    if new.tool.as_ref().is_none_or(|t| t.input.is_null()) {
        new.tool = old.tool.clone();
    }
    Some(new)
}

/// Whether a hook's prompt is for the tool a dialog read off the screen names: the same name, Edit for MultiEdit, or
/// any tool of the MCP server an MCP dialog names (`mcp__<server>` for `mcp__<server>__<tool>`).
fn same_tool(screen: &BlockedPrompt, hook: &BlockedPrompt) -> bool {
    let (Some(s), Some(h)) = (&screen.tool, &hook.tool) else { return true };
    s.name == h.name
        || (s.name == "Edit" && h.name == "MultiEdit")
        || (s.name.starts_with("mcp__") && h.name.starts_with(&format!("{}__", s.name)))
}

/// The program a harness runs as, where it isn't the harness's own name.
fn program(harness: &str) -> &str {
    match harness {
        "cursor" => "cursor-agent",
        "claude-code" => "claude",
        other => other,
    }
}

/// Whether a harness's program is installed for this user: on the node's `PATH`, or in the places installers put
/// them that a service's `PATH` often leaves out (a session manager starts agents from the person's own shell).
fn installed(harness: &str) -> bool {
    let name = program(harness);
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let mut dirs: Vec<std::path::PathBuf> =
        std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    if let Some(home) = &home {
        for d in [
            ".local/bin",
            ".bun/bin",
            ".npm-global/bin",
            ".cargo/bin",
            ".volta/bin",
            ".local/share/mise/shims",
            ".claude/local",
        ] {
            dirs.push(home.join(d));
        }
        // nvm keeps each Node version's global packages apart.
        if let Ok(versions) = std::fs::read_dir(home.join(".nvm/versions/node")) {
            dirs.extend(versions.flatten().map(|v| v.path().join("bin")));
        }
    }
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(std::path::PathBuf::from));
    dirs.iter().any(|d| executable(&d.join(name)))
}

fn executable(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

#[cfg(test)]
#[path = "sessions_missing_plugin_tests.rs"]
mod missing_plugin_tests;

#[cfg(test)]
mod tests {

    #[test]
    fn a_managers_harnesses_not_installed_here_or_named_in_node_yaml_are_marked() {
        let r = Registry::default();
        let kinds = vec!["claude".into(), "codex".into(), "gemini".into(), "amp".into()];
        let herdr = ext::SessionManagerRole { open: true, harnesses: kinds, ..Default::default() };
        r.set_roles("herdr", ext::Roles { session_manager: Some(herdr), ..Default::default() });
        r.configure_harnesses(vec!["gemini".into()]);
        // claude is installed, gemini only configured; codex and amp neither, so they're marked (a start may still
        // name them).
        let list: Vec<(String, bool)> =
            r.harnesses_found(&|n| n == "claude").into_iter().map(|h| (h.name, h.not_installed)).collect();
        let want = [("amp", true), ("claude", false), ("codex", true), ("gemini", false)];
        assert_eq!(list, want.map(|(n, m)| (n.to_string(), m)));
        assert_eq!(super::program("cursor"), "cursor-agent");
    }

    /// A session acts under its tab, unless whoever renamed the terminal tab made it read like a person, a team, a
    /// role or a plugin: then under its session ID (sc-9592).
    #[tokio::test]
    async fn a_session_whose_tab_reads_like_a_person_or_a_plugin_acts_under_its_id() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        let tabs = [
            ("s1", "review"),
            ("s2", "plugin:runner"),
            ("s3", "Person:nathan"),
            ("s4", " team:ops"),
            ("plugin:x", "plugin:y"),
            ("s6", "*"),
            ("s7", "-"),
            ("*", "-"),
        ];
        r.replace("herdr", Role::Manager, tabs.iter().map(|(id, t)| info(id, t, json!({}))).collect()).await;
        let name = |id: &'static str| {
            let r = &r;
            async move { r.get(id).await.unwrap().name().to_string() }
        };
        assert_eq!(name("s1").await, "review");
        assert_eq!(name("s2").await, "s2");
        assert_eq!(name("s3").await, "s3");
        assert_eq!(name("s4").await, "s4");
        // Nor every session there, nor the node's shell (sc-11881)
        assert_eq!(name("s6").await, "s6");
        assert_eq!(name("s7").await, "s7");
        assert_eq!(name("*").await, "session-star", "no glob in a name the node picks");
        // An ID that itself reads like a reserved name (sc-10071): escaped, so it names nothing the policy knows
        assert_eq!(name("plugin:x").await, "session-plugin-x");
        assert!(!fleetlayer_protocol::ext::reserved_tab(&name("plugin:x").await));
        // and what's addressed to that name comes back to it, as to any session's name
        let found = r.find("session-plugin-x").await;
        assert_eq!(found.iter().map(|s| s.session_id.as_str()).collect::<Vec<_>>(), ["plugin:x"]);
        assert_eq!(r.find("review").await.len(), 1);
        // A real tab of that name too: both answer, so a send to it is refused as ambiguous, never guessed
        r.replace(
            "herdr",
            Role::Manager,
            tabs.iter().chain([&("s5", "session-plugin-x")]).map(|(id, t)| info(id, t, json!({}))).collect(),
        )
        .await;
        assert_eq!(r.find("session-plugin-x").await.len(), 2);
        // Its tab is still its tab, for showing and for finding it.
        assert_eq!(r.get("s2").await.unwrap().tab(), Some("plugin:runner"));
        // What the node sends the control plane as the caller when it acts (starts, handoffs, closes, shares):
        // never the reserved tab, and `-` when even its ID reads like a reserved name.
        let caller = |id: &'static str| {
            let r = &r;
            async move { Session::caller(r.get(id).await.as_ref()).to_string() }
        };
        assert_eq!(caller("s1").await, "review");
        assert_eq!(caller("s2").await, "s2");
        assert_eq!(caller("s3").await, "s3");
        assert_eq!(caller("plugin:x").await, "-");
        assert_eq!(Session::caller(None), "-");
    }

    #[tokio::test]
    async fn a_plugins_new_roles_reach_its_sessions_capabilities_and_every_watcher() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        let herdr = |keys| ext::Roles {
            session_manager: Some(ext::SessionManagerRole { keys, ..Default::default() }),
            ..Default::default()
        };
        r.set_roles("herdr", herdr(true));
        r.replace("herdr", Role::Manager, vec![info("s1", "t", json!({"harness": "claude"}))]).await;
        assert!(r.get("s1").await.unwrap().capabilities().say.is_some());
        let mut changes = r.subscribe();
        r.set_roles("herdr", herdr(true));
        assert!(changes.try_recv().is_err(), "the same roles change nothing");
        r.set_roles("herdr", herdr(false));
        assert_eq!(changes.try_recv().unwrap(), Change::Reset);
        let s = r.all().await.remove(0);
        assert!(s.capabilities().say.is_none() && !s.capabilities().interrupt, "nothing typed or pressed without keys");
        // Whatever a plugin put in the session's meta is replaced by the node's own.
        r.replace(
            "herdr",
            Role::Manager,
            vec![info("s1", "t", json!({"harness": "claude", "capabilities": {"commands": true}}))],
        )
        .await;
        assert!(!r.get("s1").await.unwrap().capabilities().commands);
    }

    #[tokio::test]
    async fn a_session_s_project_comes_from_its_folder_then_the_person_s_latest_choice() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        let cfg = vec![
            crate::projects::ProjectConfig {
                name: "VisualCI".into(),
                folders: vec!["/code/visualci*".into()],
                tabs: vec![],
            },
            crate::projects::ProjectConfig {
                name: "DocSpring".into(),
                folders: vec!["/code/docspring".into()],
                tabs: vec!["ds *".into()],
            },
        ];
        r.set_projects(crate::projects::Projects::new(&cfg, std::path::Path::new("/home/sam"), None));
        let groups = |on| ext::Roles {
            session_manager: Some(ext::SessionManagerRole { groups: on, ..Default::default() }),
            ..Default::default()
        };
        r.set_roles("herdr", groups(true));
        let at = |cwd: &str, extra| {
            let mut i = info("s1", "t", extra);
            i.cwd = Some(cwd.into());
            i
        };
        r.replace("herdr", Role::Manager, vec![at("/code/visualci-site", json!({}))]).await;
        assert_eq!(r.get("s1").await.unwrap().meta.project.as_deref(), Some("VisualCI"));
        r.replace("herdr", Role::Manager, vec![at("/tmp", json!({}))]).await;
        assert_eq!(r.get("s1").await.unwrap().meta.project.as_deref(), Some("Other"));
        // Picked in herdr: kept as the person's choice, even once herdr shows what the node sent back.
        r.replace("herdr", Role::Manager, vec![at("/code/visualci", json!({"chosenProject": "DocSpring"}))]).await;
        assert_eq!(r.get("s1").await.unwrap().meta.project.as_deref(), Some("DocSpring"));
        r.replace("herdr", Role::Manager, vec![at("/code/visualci", json!({}))]).await;
        assert_eq!(r.get("s1").await.unwrap().meta.project.as_deref(), Some("DocSpring"));
        // `fleetlayer session project` is a later choice, and --clear goes back to the folder.
        assert!(r.choose_project("s1", Some("Launch")).await.unwrap());
        assert_eq!(r.get("s1").await.unwrap().meta.project.as_deref(), Some("Launch"));
        assert!(r.choose_project("s1", None).await.unwrap());
        assert_eq!(r.get("s1").await.unwrap().meta.project.as_deref(), Some("VisualCI"));
        // A manager that can't show groups doesn't pick: whatever it says is ignored.
        r.set_roles("tmux", groups(false));
        let mut t = info("s2", "t", json!({"chosenProject": "DocSpring"}));
        t.cwd = Some("/code/visualci".into());
        r.replace("tmux", Role::Manager, vec![t]).await;
        assert_eq!(r.get("s2").await.unwrap().meta.project.as_deref(), Some("VisualCI"));
        // A tab a project names places it before any folder does.
        let mut t = info("s3", "ds billing", json!({}));
        t.cwd = Some("/code/visualci".into());
        r.replace("tmux", Role::Manager, vec![t]).await;
        assert_eq!(r.get("s3").await.unwrap().meta.project.as_deref(), Some("DocSpring"));
    }

    #[tokio::test]
    async fn a_queued_message_the_node_typed_names_who_said_it() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        let t = "From the phone: look at\nthe login page";
        r.note_said("s1", t, t, "person:nathan", Some("person:nathan/message-1"));
        r.note_said("s2", "elsewhere", "elsewhere", "person:dana", None);
        let q =
            |text: &str| ext::QueuedMessage { text: text.into(), at: Timestamp::now(), from: None, message_id: None };
        let mut queued = vec![q("From the phone: look at the login page"), q("typed in the terminal"), q("elsewhere")];
        r.label_queued("s1", &mut queued);
        assert_eq!(queued[0].from.as_deref(), Some("person:nathan"));
        assert_eq!(queued[0].message_id.as_deref(), Some("message-1"), "the device's own ID, not the node's key");
        assert_eq!(queued[1].from, None);
        assert_eq!(queued[2].from, None, "said into another session");
    }

    #[test]
    fn a_queued_message_is_a_say_only_of_the_same_text_queued_near_it() {
        let r = Registry::default();
        let at = |secs: i64| Timestamp::now() + SignedDuration::from_secs(secs);
        let q =
            |text: &str, t: Timestamp| ext::QueuedMessage { text: text.into(), at: t, from: None, message_id: None };
        r.note_said("s1", "yes", "yes", "person:nathan", Some("person:nathan/message-1"));
        r.note_said("s1", "no", "no", "person:nathan", Some("person:nathan/message-2"));
        r.note_said("s1", "yes", "yes", "person:nathan", Some("person:nathan/message-3"));
        let ids = |said: Vec<Option<Said>>| said.into_iter().map(|s| s.and_then(|s| s.id)).collect::<Vec<_>>();
        // Two "yes" queued now: the two says of it, oldest first; the text typed in the terminal is nobody's.
        assert_eq!(
            ids(r.said_for("s1", &[q("yes", at(0)), q("typed", at(0)), q("yes", at(1))])),
            [Some("person:nathan/message-1".into()), None, Some("person:nathan/message-3".into())]
        );
        // A "yes" queued an hour later is the terminal's, not one of these says.
        assert_eq!(ids(r.said_for("s1", &[q("yes", at(3600))])), [None]);
        // Each say once: a third "yes" now has none left.
        assert!(r.said_for("s1", &[q("yes", at(0)), q("yes", at(0)), q("yes", at(0))])[2].is_none());
        // Typed again under the same ID (put back in the queue): one record.
        r.note_said("s1", "yes", "yes", "person:nathan", Some("person:nathan/message-1"));
        assert_eq!(
            ids(r.said_for("s1", &[q("yes", at(0)), q("yes", at(0))])),
            [Some("person:nathan/message-3".into()), Some("person:nathan/message-1".into())]
        );
        r.forget_said("person:nathan/message-3");
        assert_eq!(ids(r.said_for("s1", &[q("yes", at(0))])), [Some("person:nathan/message-1".into())]);
    }

    use super::*;
    use fleetlayer_protocol::acp::SessionInfoTag;
    use serde_json::json;

    pub(super) fn info(id: &str, tab: &str, extra: serde_json::Value) -> SessionInfo {
        let mut meta = json!({"harness":"claude","address":format!("p-{id}"),"tab":tab,"status":"idle","running":true});
        meta.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        serde_json::from_value(json!({"sessionId":id,"title":tab,"_meta":{"fleetlayer.dev/session":meta}})).unwrap()
    }

    /// Codex at its hooks review screen reads as idle to its session manager: the start-up prompt read off its screen
    /// makes it blocked, through every refresh of the manager's list, and idle again once the screen goes (sc-8651).
    #[tokio::test]
    async fn another_agent_at_a_start_up_screen_is_blocked_until_it_goes() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        let codex = || info("c1", "codex", json!({"harness": "codex"}));
        r.replace("herdr", Role::Manager, vec![codex()]).await;
        let p = crate::act::read_startup(crate::act::live_tests::CODEX_HOOKS).unwrap();
        r.set_startup_prompt("c1", None, p.clone()).await;
        let s = r.get("c1").await.unwrap();
        assert_eq!((s.meta.status, s.meta.status_changed_at), (Some(Status::Blocked), Some(p.at)));
        r.replace("herdr", Role::Manager, vec![codex()]).await;
        let s = r.get("c1").await.unwrap();
        assert_eq!((s.meta.status, s.meta.status_changed_at), (Some(Status::Blocked), Some(p.at)), "kept, and since");
        r.clear_screen_prompt("c1", Some(&p.id)).await;
        let s = r.get("c1").await.unwrap();
        assert_eq!((s.meta.status, s.meta.blocked_prompt()), (Some(Status::Idle), None));
    }

    /// One agent session in two panes at once (resumed in a new tab while herdr revived it in its old one): a
    /// problem for the node's health, naming both places, until only one is left (sc-8012).
    #[tokio::test]
    async fn one_session_listed_twice_is_a_problem_until_one_is_left() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        let at = |pane: &str| info("7e3a6204", "talira worker 2", json!({"address": pane}));
        r.replace("herdr", Role::Manager, vec![at("w1:p3"), at("w1:p4"), info("b", "b", json!({}))]).await;
        let p = r.duplicate_problems();
        assert_eq!(p.len(), 1, "{p:?}");
        assert_eq!(
            p[0],
            "session 7e3a6204 runs 2 times at once (herdr: w1:p3, w1:p4), all on one transcript: close all but one"
        );
        // Unnamed panes (`@<pane>`) are each their own.
        r.replace(
            "herdr",
            Role::Manager,
            vec![at("w1:p4"), info("@w1:p5", "x", json!({})), info("@w1:p6", "y", json!({}))],
        )
        .await;
        assert!(r.duplicate_problems().is_empty());
    }

    #[tokio::test]
    async fn a_typed_prompt_right_after_a_delivery_is_the_delivery() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        r.replace("herdr", Role::Manager, vec![info("a", "a", json!({}))]).await;
        let t0 = Timestamp::now();
        let turn = |cause, secs: i64, detail: &str| Turn {
            cause,
            at: t0 + SignedDuration::from_secs(secs),
            from: None,
            detail: Some(detail.into()),
        };
        r.note_turn("a", turn(TurnCause::Message, 0, "message")).await;
        // The harness sees the typed-in delivery as typed: still the message.
        let u = SessionInfoUpdate {
            session_update: SessionInfoTag::SessionInfoUpdate,
            title: None,
            updated_at: None,
            meta: Some(ext::meta_with(
                meta_key::SESSION,
                &SessionMeta { turn: Some(turn(TurnCause::Person, 2, "typed")), ..Default::default() },
            )),
        };
        r.update("claude-code", "a", &u).await;
        assert_eq!(r.get("a").await.unwrap().meta.turn.unwrap().cause, TurnCause::Message);
        // Later, a person typing is theirs; an older signal never replaces a newer one.
        r.note_turn("a", turn(TurnCause::Person, 30, "typed")).await;
        r.note_turn("a", turn(TurnCause::Message, 20, "message")).await;
        assert_eq!(r.get("a").await.unwrap().meta.turn.unwrap().cause, TurnCause::Person);
        // A manager's list keeps it.
        r.replace("herdr", Role::Manager, vec![info("a", "a", json!({}))]).await;
        assert_eq!(r.get("a").await.unwrap().meta.turn.unwrap().cause, TurnCause::Person);
    }

    /// A start's first prompt is the starter's turn: the harness's "typed" for it, however long Claude Code takes to
    /// begin, doesn't make it a person's. Once its turn began, a person typing is theirs again.
    #[tokio::test]
    async fn a_starts_first_prompt_is_the_starters_turn() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        r.replace("herdr", Role::Manager, vec![info("a", "a", json!({}))]).await;
        let t0 = Timestamp::now();
        let typed = |secs: i64| SessionInfoUpdate {
            session_update: SessionInfoTag::SessionInfoUpdate,
            title: None,
            updated_at: None,
            meta: Some(ext::meta_with(
                meta_key::SESSION,
                &SessionMeta {
                    turn: Some(Turn {
                        cause: TurnCause::Person,
                        at: t0 + SignedDuration::from_secs(secs),
                        from: None,
                        detail: Some("typed".into()),
                    }),
                    ..Default::default()
                },
            )),
        };
        r.note_starting("a", t0, std::time::Duration::from_secs(60));
        r.note_turn("a", crate::start::start_turn(Some("quietdeck@agents"), t0)).await;
        r.update("claude-code", "a", &typed(25)).await;
        let t = r.get("a").await.unwrap().meta.turn.unwrap();
        assert_eq!(
            (t.cause, t.from.as_deref(), t.detail.as_deref()),
            (TurnCause::Message, Some("quietdeck@agents"), Some("start"))
        );
        r.started("a");
        r.update("claude-code", "a", &typed(40)).await;
        assert_eq!(r.get("a").await.unwrap().meta.turn.unwrap().cause, TurnCause::Person);
        // A person's start (or their shell's) is a person's turn.
        let p = crate::start::start_turn(Some("person:nathan"), t0);
        assert_eq!((p.cause, p.from.as_deref()), (TurnCause::Person, Some("nathan")));
        assert_eq!(crate::start::start_turn(None, t0).cause, TurnCause::Person);
    }

    #[tokio::test]
    async fn a_wrong_name_gets_running_tabs_that_contain_it() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        r.replace(
            "herdr",
            Role::Manager,
            vec![
                info("a", "quietdeck triage", json!({})),
                info("b", "Triage Notes", json!({})),
                info("c", "ci", json!({})),
                info("d", "old triage", json!({"running": false})),
            ],
        )
        .await;
        let all = r.all().await;
        assert_eq!(
            crate::deliver::suggest(&all, "triage", "agents-triage"),
            vec!["Triage Notes@agents-triage", "quietdeck triage@agents-triage"],
            "any case, running only"
        );
        assert!(crate::deliver::suggest(&all, "billing", "n").is_empty());
    }

    #[tokio::test]
    async fn a_managers_list_replaces_its_sessions_and_a_harness_adds_delivery() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        r.replace("herdr", Role::Manager, vec![info("a", "planning", json!({"order": 4})), info("b", "ci", json!({}))])
            .await;
        r.replace("claude", Role::Harness, vec![info("a", "", json!({"deliverable": true}))]).await;
        let a = r.get("a").await.unwrap();
        assert_eq!(a.tab(), Some("planning"), "the harness doesn't overwrite the manager's fields");
        assert_eq!(a.meta.order, Some(4), "nor its place in the manager's list");
        assert_eq!(a.harness_plugin.as_deref(), Some("claude"));

        r.replace("herdr", Role::Manager, vec![info("a", "planning", json!({}))]).await;
        assert!(r.get("b").await.is_none(), "b is no longer listed by anyone");
        assert_eq!(
            r.get("a").await.unwrap().harness_plugin.as_deref(),
            Some("claude"),
            "the manager's relist keeps the harness"
        );
    }

    #[tokio::test]
    async fn a_harness_names_an_unnamed_session_by_its_address() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        let unnamed =
            |status: &str| info("@w1:p5", "gem", json!({"harness": "gemini", "address": "w1:p5", "status": status}));
        r.replace("herdr", Role::Manager, vec![unnamed("idle")]).await;
        r.replace(
            "gemini",
            Role::Harness,
            vec![info("g1", "", json!({"harness": "gemini", "address": "w1:p5", "deliverable": false}))],
        )
        .await;
        assert!(r.get("@w1:p5").await.is_none(), "moved to the harness's ID");
        let g = r.get("g1").await.unwrap();
        assert_eq!(
            (g.tab(), g.manager.as_deref(), g.harness_plugin.as_deref()),
            (Some("gem"), Some("herdr"), Some("gemini"))
        );
        assert_eq!(g.meta.named, Some(true));
        assert_eq!(r.find("@w1:p5").await.len(), 1, "still found by its old name");
        assert_eq!(g.manager_session_id(), "@w1:p5", "and the manager is asked by the ID it knows");
        // The manager keeps listing it unnamed, and its updates and end land on the named session.
        r.replace("herdr", Role::Manager, vec![unnamed("working")]).await;
        assert!(r.get("@w1:p5").await.is_none());
        assert_eq!(r.get("g1").await.unwrap().status(), Status::Working);
        assert_eq!(r.get("g1").await.unwrap().manager_session_id(), "@w1:p5", "kept across the manager's lists");
        let e = SessionEnded { session_id: "@w1:p5".into(), at: Timestamp::now(), how: How::TabClosed };
        r.ended(&e).await;
        assert!(!r.get("g1").await.unwrap().running());
    }

    #[tokio::test]
    async fn a_prompts_tool_says_its_kind_whatever_the_harness_calls_it() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        let prompt = |name: &str, input: serde_json::Value| {
            json!({"harness": "codex", "address": "w1:p1", "prompt": {"id": "p1", "kind": "permission", "at": "2026-12-01T00:00:00Z",
                "source": "hook", "tool": {"name": name, "input": input}}})
        };
        r.replace(
            "codex",
            Role::Harness,
            vec![info("t1", "", prompt("shell", json!({"command": "rm -rf build", "reason": "clean up"})))],
        )
        .await;
        let t = r.get("t1").await.unwrap().meta.blocked_prompt().unwrap().tool.clone().unwrap();
        assert_eq!(
            (t.kind.as_deref(), t.command.as_deref(), t.description.as_deref()),
            (Some("shell"), Some("rm -rf build"), Some("clean up"))
        );
        r.replace("codex", Role::Harness, vec![info("t1", "", prompt("mcp__fleetlayer__me", json!({})))]).await;
        let t = r.get("t1").await.unwrap().meta.blocked_prompt().unwrap().tool.clone().unwrap();
        assert_eq!(t.kind.as_deref(), Some("other"));
        assert_eq!(t.mcp, Some(ext::PromptMcpTool { server: "fleetlayer".into(), tool: "me".into() }));
        // What the plugin said itself is kept.
        let mut own = prompt("custom_runner", json!({}));
        own["prompt"]["tool"]["kind"] = json!("shell");
        r.replace("codex", Role::Harness, vec![info("t1", "", own)]).await;
        let t = r.get("t1").await.unwrap().meta.blocked_prompt().unwrap().tool.clone().unwrap();
        assert_eq!(t.kind.as_deref(), Some("shell"));
    }

    #[tokio::test]
    async fn a_session_without_an_address_joins_its_pane_only_when_nothing_else_could_be_meant() {
        crate::test_watchdog::watch();
        let at = |mut i: SessionInfo, cwd: &str| {
            i.cwd = Some(cwd.into());
            i
        };
        let pane = |p: &str, cwd: &str| at(info(&format!("@{p}"), p, json!({"harness": "codex", "address": p})), cwd);
        let thread = |id: &str, cwd: &str| {
            at(
                info(id, "", json!({"harness": "codex", "address": null, "deliverable": true, "status": "working"})),
                cwd,
            )
        };
        // One Codex pane and one thread in /w (and a trailing slash doesn't matter): joined.
        let r = Registry::default();
        r.replace("herdr", Role::Manager, vec![pane("w1:p1", "/w"), pane("w1:p2", "/other")]).await;
        r.replace("codex", Role::Harness, vec![thread("t1", "/w/"), thread("t2", "/elsewhere")]).await;
        let t = r.get("t1").await.unwrap();
        assert_eq!((t.manager.as_deref(), t.manager_session_id()), (Some("herdr"), "@w1:p1"));
        assert!(r.get("@w1:p1").await.is_none());
        let apart = r.get("t2").await.unwrap();
        assert!(apart.manager.is_none(), "no pane in its folder: apart");
        assert_eq!(apart.status(), Status::Working, "with the harness's own status, no manager saying otherwise");
        assert!(r.get("@w1:p2").await.is_some(), "a pane with no thread in its folder stays as it was");
        // Two Codex panes in /w: either could show it, so neither is taken.
        let r = Registry::default();
        r.replace("herdr", Role::Manager, vec![pane("w1:p1", "/w"), pane("w1:p3", "/w")]).await;
        r.replace("codex", Role::Harness, vec![thread("t1", "/w")]).await;
        assert!(r.get("t1").await.unwrap().manager.is_none());
        assert!(r.get("@w1:p1").await.is_some() && r.get("@w1:p3").await.is_some());
        // Two threads in /w (one whose TUI closed): the one pane could show either.
        let r = Registry::default();
        r.replace("herdr", Role::Manager, vec![pane("w1:p1", "/w")]).await;
        r.replace("codex", Role::Harness, vec![thread("t1", "/w"), thread("t2", "/w")]).await;
        assert!(r.get("t1").await.unwrap().manager.is_none() && r.get("t2").await.unwrap().manager.is_none());
        // A folder join holds through the lists after it: the pane it took is gone from the registry then, so it can't
        // be found again, and herdr's next list brought it back as a session of its own (sc-12674, after a restart).
        let r = Registry::default();
        r.replace("herdr", Role::Manager, vec![pane("w1:p1", "/w")]).await;
        r.replace("codex", Role::Harness, vec![thread("t1", "/w")]).await;
        for _ in 0..2 {
            r.replace("codex", Role::Harness, vec![thread("t1", "/w")]).await;
            r.replace("herdr", Role::Manager, vec![pane("w1:p1", "/w")]).await;
            let ids: Vec<String> = r.all().await.into_iter().map(|s| s.session_id).collect();
            assert_eq!(ids, vec!["t1".to_string()], "one session");
            assert_eq!(r.get("t1").await.unwrap().manager.as_deref(), Some("herdr"));
        }
        // A thread named after another tab is never that tab's: after a restart of the node, the pane of a session
        // whose thread wasn't listed took a start's new thread in the same folder (sc-12674). Named after the pane's
        // tab, it joins.
        let tab_pane =
            |p: &str, tab: &str| at(info(&format!("@{p}"), tab, json!({"harness": "codex", "address": p})), "/w");
        let named = |id: &str, name: &str| {
            at(info(id, name, json!({"harness": "codex", "address": null, "deliverable": true, "tab": null})), "/w")
        };
        let r = Registry::default();
        r.replace("herdr", Role::Manager, vec![tab_pane("w1:pR", "parity 1")]).await;
        r.replace("codex", Role::Harness, vec![named("t2", "parity 2")]).await;
        assert!(r.get("t2").await.unwrap().manager.is_none(), "another tab's pane: apart");
        assert!(r.get("@w1:pR").await.is_some());
        let r = Registry::default();
        r.replace("herdr", Role::Manager, vec![tab_pane("w1:pR", "parity 1")]).await;
        r.replace("codex", Role::Harness, vec![named("t1", "parity 1")]).await;
        assert_eq!(r.get("t1").await.unwrap().manager_session_id(), "@w1:pR", "its own tab's pane: joined");
        // Another agent's pane in the same folder is never a candidate.
        let r = Registry::default();
        let claude = at(info("@w1:p4", "c", json!({"harness": "claude", "address": "w1:p4"})), "/w");
        r.replace("herdr", Role::Manager, vec![claude]).await;
        r.replace("codex", Role::Harness, vec![thread("t1", "/w")]).await;
        assert!(r.get("t1").await.unwrap().manager.is_none());
        // A session herdr already runs under its own ID isn't the one unnamed pane another manager has in its folder
        // (Orca's chat beside a herdr tab running Claude Code in the same repository).
        let r = Registry::default();
        let tab = at(info("s1", "mobile", json!({"harness": "claude"})), "/w");
        r.replace("herdr", Role::Manager, vec![tab]).await;
        let chat = at(
            info("@orca_session_id:c1", "main", json!({"harness": "claude", "address": "orca_session_id:c1"})),
            "/w",
        );
        r.replace("orca", Role::Manager, vec![chat]).await;
        let claude = at(info("s1", "", json!({"harness": "claude", "address": null, "deliverable": true})), "/w");
        r.replace("claude", Role::Harness, vec![claude]).await;
        let s1 = r.get("s1").await.unwrap();
        assert_eq!((s1.manager.as_deref(), s1.tab()), (Some("herdr"), Some("mobile")), "still herdr's tab");
        assert!(r.get("@orca_session_id:c1").await.is_some(), "the chat stays apart");
        // The same when the harness names the pane itself (an agent that inherited another manager's pane variable).
        let claude = at(
            info("s1", "", json!({"harness": "claude", "address": "orca_session_id:c1", "deliverable": true})),
            "/w",
        );
        r.replace("claude", Role::Harness, vec![claude]).await;
        let s1 = r.get("s1").await.unwrap();
        assert_eq!((s1.manager.as_deref(), s1.tab()), (Some("herdr"), Some("mobile")), "still herdr's tab");
        assert!(r.get("@orca_session_id:c1").await.is_some());
        // The same while the node starts, when the harness lists before herdr does: its names wait for every plugin.
        let r = Registry::default();
        r.expect_plugins(["herdr", "orca", "claude"].map(String::from));
        let chat = at(
            info("@orca_session_id:c1", "main", json!({"harness": "claude", "address": "orca_session_id:c1"})),
            "/w",
        );
        r.replace("orca", Role::Manager, vec![chat]).await;
        assert!(!r.plugin_settled("orca"));
        let claude = at(info("s1", "", json!({"harness": "claude", "address": null, "deliverable": true})), "/w");
        r.replace("claude", Role::Harness, vec![claude.clone()]).await;
        assert!(!r.plugin_settled("claude"));
        assert!(r.get("@orca_session_id:c1").await.is_some(), "the chat isn't taken before herdr lists");
        r.replace("herdr", Role::Manager, vec![at(info("s1", "mobile", json!({"harness": "claude"})), "/w")]).await;
        assert!(r.plugin_settled("herdr"), "the last one");
        r.replace("claude", Role::Harness, vec![claude]).await;
        let s1 = r.get("s1").await.unwrap();
        assert_eq!((s1.manager.as_deref(), s1.tab()), (Some("herdr"), Some("mobile")), "herdr's tab");
        assert!(r.get("@orca_session_id:c1").await.is_some(), "the chat stays apart");
        // Once every plugin has listed, the one unnamed pane in a folder takes its name as before.
        let r = Registry::default();
        r.expect_plugins(["orca", "claude"].map(String::from));
        let chat = at(
            info("@orca_session_id:c1", "main", json!({"harness": "claude", "address": "orca_session_id:c1"})),
            "/w",
        );
        r.replace("orca", Role::Manager, vec![chat]).await;
        let claude = at(info("s1", "", json!({"harness": "claude", "address": null, "deliverable": true})), "/w");
        r.replace("claude", Role::Harness, vec![claude.clone()]).await;
        assert!(r.get("@orca_session_id:c1").await.is_some(), "not yet");
        assert!(!r.plugin_settled("orca") && r.plugin_settled("claude"));
        r.replace("claude", Role::Harness, vec![claude]).await;
        assert!(r.get("@orca_session_id:c1").await.is_none(), "named now");
        assert_eq!(r.get("s1").await.unwrap().manager.as_deref(), Some("orca"));
    }

    #[tokio::test]
    async fn a_harness_never_takes_another_harnesss_session() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        // herdr runs Claude Code in w1:p1; a gemini plugin claiming that pane is ignored.
        r.replace("herdr", Role::Manager, vec![info("@w1:p1", "c", json!({"harness": "claude", "address": "w1:p1"}))])
            .await;
        r.replace("gemini", Role::Harness, vec![info("g1", "", json!({"harness": "gemini", "address": "w1:p1"}))])
            .await;
        assert!(r.get("@w1:p1").await.is_some(), "the Claude pane stays as it was");
        // A claude session the Claude plugin reports can't be claimed by ID through another pane either.
        r.replace("claude", Role::Harness, vec![info("s1", "", json!({"deliverable": true}))]).await;
        r.replace("herdr", Role::Manager, vec![info("@w1:p2", "x", json!({"harness": "gemini", "address": "w1:p2"}))])
            .await;
        r.replace("gemini", Role::Harness, vec![info("s1", "", json!({"harness": "gemini", "address": "w1:p2"}))])
            .await;
        assert!(r.get("@w1:p2").await.is_some(), "not moved onto the Claude session");
        assert_eq!(r.get("s1").await.unwrap().meta.harness.as_deref(), Some("claude"));
    }

    #[tokio::test]
    async fn a_harness_without_a_channel_still_owns_its_sessions_transcripts() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        r.replace("herdr", Role::Manager, vec![info("g", "gem", json!({}))]).await;
        r.replace("gemini", Role::Harness, vec![info("g", "", json!({"deliverable": false}))]).await;
        let g = r.get("g").await.unwrap();
        assert_eq!(g.harness_plugin.as_deref(), Some("gemini"), "asked for its transcript and prompts");
        assert_eq!(g.meta.deliverable, Some(false), "and still typed into");
        r.replace("gemini", Role::Harness, vec![]).await;
        assert_eq!(r.get("g").await.unwrap().harness_plugin, None);
    }

    #[tokio::test]
    async fn updates_merge_ended_sessions_stay_listed_and_names_resolve() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        r.replace("herdr", Role::Manager, vec![info("a", "planning", json!({})), info("b", "planning", json!({}))])
            .await;
        let u = SessionInfoUpdate {
            session_update: SessionInfoTag::SessionInfoUpdate,
            title: None,
            updated_at: None,
            meta: Some(ext::meta_with(meta_key::SESSION, &json!({"status":"working"}))),
        };
        assert!(r.update("herdr", "a", &u).await);
        assert_eq!(r.get("a").await.unwrap().status(), Status::Working);
        assert!(!r.update("herdr", "zzz", &u).await, "an unknown session with too little to list");

        assert_eq!(r.find("planning").await.len(), 2, "ambiguous");
        r.ended(&SessionEnded { session_id: "b".into(), at: Timestamp::now(), how: How::TabClosed }).await;
        assert_eq!(r.find("planning").await.len(), 1);
        r.replace("herdr", Role::Manager, vec![info("a", "planning", json!({}))]).await;
        assert!(!r.get("b").await.unwrap().running(), "an ended session stays listed, not running");
    }

    #[tokio::test]
    async fn an_unnamed_session_moves_to_its_real_id() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        r.replace("herdr", Role::Manager, vec![info("@p1", "new", json!({"named": false}))]).await;
        r.renamed("herdr", "@p1", "real").await;
        assert!(r.get("@p1").await.is_none());
        assert_eq!(r.get("real").await.unwrap().meta.named, Some(true));
    }

    /// The harness's list carries the queue, labelled with who the node typed it for; the manager's relist keeps it;
    /// the plugin going away takes it off.
    #[tokio::test]
    async fn queued_messages_come_from_the_harness_list_and_outlast_a_managers_relist() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        r.replace("herdr", Role::Manager, vec![pane_named()]).await;
        let t = "From the phone: look at the footer";
        r.note_said("2a8e", t, t, "person:nathan", None);
        let mut cc = claude_code();
        cc.meta.as_mut().unwrap().insert(
            meta_key::SESSION.into(),
            json!({"harness": "claude", "deliverable": true, "queued": [
                {"text": "From the phone: look at  the footer", "at": Timestamp::now().to_string()},
                {"text": "typed in the terminal", "at": Timestamp::now().to_string()}]}),
        );
        r.replace("claude-code", Role::Harness, vec![cc]).await;
        let q = r.get("2a8e").await.unwrap().meta.queued.unwrap();
        assert_eq!((q[0].from.as_deref(), q[1].from.as_deref()), (Some("person:nathan"), None));
        r.replace("herdr", Role::Manager, vec![pane_named()]).await;
        assert_eq!(r.get("2a8e").await.unwrap().meta.queued.map(|q| q.len()), Some(2), "the manager's relist keeps it");
        r.plugin_gone("claude-code").await;
        assert_eq!(r.get("2a8e").await.unwrap().meta.queued, None);
    }

    /// The model a session is on is its harness's to say, in its list or in an update: the manager's relist, which
    /// replaces the rest of what's known of the session, keeps it (found live: no session showed a model, sc-10674).
    #[tokio::test]
    async fn a_sessions_model_comes_from_its_harness_and_outlasts_a_managers_relist() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        r.replace("herdr", Role::Manager, vec![pane_named()]).await;
        let mut cc = claude_code();
        cc.meta.as_mut().unwrap().insert(
            meta_key::SESSION.into(),
            json!({"harness": "claude", "deliverable": true,
                "model": {"name": "Opus 5.5", "id": "claude-opus-5-5", "value": "opus"}}),
        );
        r.replace("claude-code", Role::Harness, vec![cc]).await;
        let name = |s: Session| s.meta.model.map(|m| m.name);
        assert_eq!(name(r.get("2a8e").await.unwrap()).as_deref(), Some("Opus 5.5"), "from the harness's list");
        r.replace("herdr", Role::Manager, vec![pane_named()]).await;
        assert_eq!(name(r.get("2a8e").await.unwrap()).as_deref(), Some("Opus 5.5"), "the manager's relist keeps it");
        // A harness list that names none (a session resumed, before its first reply) leaves what was known.
        r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
        assert_eq!(name(r.get("2a8e").await.unwrap()).as_deref(), Some("Opus 5.5"));
    }

    /// herdr's pane before it ties it to the session's ID.
    fn pane() -> SessionInfo {
        info("@w5:p70", "fltest", json!({"address": "w5:p70", "named": false, "order": 7}))
    }

    /// herdr's entry once it knows the ID.
    fn pane_named() -> SessionInfo {
        info("2a8e", "fltest", json!({"address": "w5:p70", "order": 7}))
    }

    /// Claude Code's own registration: its ID and a channel, no pane.
    fn claude_code() -> SessionInfo {
        serde_json::from_value(json!({"sessionId": "2a8e", "cwd": "/w", "title": "fltest",
            "_meta": {"fleetlayer.dev/session": {"harness": "claude", "deliverable": true}}}))
        .unwrap()
    }

    async fn assert_both_halves(r: &Registry, manager_id: Option<&str>) {
        assert!(r.get("@w5:p70").await.is_none(), "one record: {:?}", r.all().await);
        let s = r.get("2a8e").await.unwrap();
        assert_eq!(
            (s.manager.as_deref(), s.harness_plugin.as_deref(), s.meta.deliverable),
            (Some("herdr"), Some("claude-code"), Some(true)),
            "{s:?}"
        );
        assert_eq!((s.meta.address.as_deref(), s.tab()), (Some("w5:p70"), Some("fltest")));
        assert_eq!(s.meta.order, Some(7), "its place in the manager's list comes with the manager's half");
        assert_eq!(s.manager_id.as_deref(), manager_id);
        assert_ne!(s.meta.named, Some(false), "never shown as unnamed");
    }

    /// The relists that can follow a merge, in either order and with a list herdr took before it knew the name.
    async fn relist_keeps_both_halves(r: &Registry) {
        r.replace("herdr", Role::Manager, vec![pane()]).await;
        assert_both_halves(r, Some("@w5:p70")).await;
        r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
        assert_both_halves(r, Some("@w5:p70")).await;
        r.replace("herdr", Role::Manager, vec![pane_named()]).await;
        assert_both_halves(r, None).await;
        r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
        r.replace("herdr", Role::Manager, vec![pane_named()]).await;
        assert_both_halves(r, None).await;
    }

    fn renamed_change(rx: &mut broadcast::Receiver<Change>) -> Option<String> {
        while let Ok(c) = rx.try_recv() {
            if let Change::Removed { session_id, renamed_to } = c {
                assert_eq!(session_id, "@w5:p70");
                return renamed_to;
            }
        }
        None
    }

    #[tokio::test]
    async fn a_pane_renamed_after_the_harness_listed_the_session_keeps_its_channel() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
        r.replace("herdr", Role::Manager, vec![pane()]).await;
        assert_eq!(r.all().await.len(), 2, "two records until herdr knows the ID");
        let mut rx = r.subscribe();
        r.renamed("herdr", "@w5:p70", "2a8e").await;
        assert_eq!(renamed_change(&mut rx).as_deref(), Some("2a8e"), "renamed, never just removed");
        assert_both_halves(&r, None).await;
        relist_keeps_both_halves(&r).await;
    }

    #[tokio::test]
    async fn a_pane_renamed_before_or_after_the_harness_lists_it_keeps_its_channel() {
        crate::test_watchdog::watch();
        // herdr's pane first, then the harness, then the rename.
        let r = Registry::default();
        r.replace("herdr", Role::Manager, vec![pane()]).await;
        r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
        r.renamed("herdr", "@w5:p70", "2a8e").await;
        assert_both_halves(&r, None).await;
        relist_keeps_both_halves(&r).await;
        // The rename before the harness lists it.
        let r = Registry::default();
        r.replace("herdr", Role::Manager, vec![pane()]).await;
        r.renamed("herdr", "@w5:p70", "2a8e").await;
        r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
        assert_both_halves(&r, None).await;
        relist_keeps_both_halves(&r).await;
    }

    #[tokio::test]
    async fn a_start_joins_its_pane_to_the_harnesss_session() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
        r.replace("herdr", Role::Manager, vec![pane()]).await;
        let mut rx = r.subscribe();
        assert!(r.join("herdr", "@w5:p70", "2a8e").await);
        assert_eq!(renamed_change(&mut rx).as_deref(), Some("2a8e"));
        assert_both_halves(&r, Some("@w5:p70")).await;
        assert_eq!(r.get("2a8e").await.unwrap().manager_session_id(), "@w5:p70", "herdr is asked by the pane");
        // herdr's own rename comes later and changes nothing; its lists then name it.
        r.renamed("herdr", "@w5:p70", "2a8e").await;
        assert_both_halves(&r, Some("@w5:p70")).await;
        relist_keeps_both_halves(&r).await;
        // Joined before herdr listed the pane at all: its first list lands on the session.
        let r = Registry::default();
        r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
        assert!(r.join("herdr", "@w5:p70", "2a8e").await);
        r.replace("herdr", Role::Manager, vec![pane()]).await;
        assert_both_halves(&r, Some("@w5:p70")).await;
    }

    #[tokio::test]
    async fn a_relist_says_which_merged_sessions_got_their_harness_back() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        assert!(r.replace("claude-code", Role::Harness, vec![claude_code()]).await.is_empty(), "new: nothing lacked");
        r.replace("herdr", Role::Manager, vec![pane_named()]).await;
        assert!(r.replace("claude-code", Role::Harness, vec![claude_code()]).await.is_empty(), "an ordinary listing");
        // A session the manager listed first gains its harness on the harness's first list: nothing to warn about.
        let r = Registry::default();
        r.replace("herdr", Role::Manager, vec![pane_named()]).await;
        assert!(r.replace("claude-code", Role::Harness, vec![claude_code()]).await.is_empty(), "first listing");
        // A merged record that lost the harness's half gets it back, and says so.
        let r = Registry::default();
        r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
        r.replace("herdr", Role::Manager, vec![pane()]).await;
        r.renamed("herdr", "@w5:p70", "2a8e").await;
        {
            let mut sessions = r.sessions.write().await;
            let s = sessions.get_mut("2a8e").unwrap();
            (s.harness_plugin, s.meta.deliverable) = (None, None);
        }
        assert_eq!(r.replace("claude-code", Role::Harness, vec![claude_code()]).await, vec!["2a8e".to_string()]);
        assert_both_halves(&r, None).await;
    }

    /// Claude Code's registration for session `id`.
    fn claude_code_as(id: &str) -> SessionInfo {
        let mut i = claude_code();
        i.session_id = id.into();
        i
    }

    #[tokio::test]
    async fn after_clear_a_new_agent_in_the_same_pane_is_its_own_session() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
        r.replace("herdr", Role::Manager, vec![pane()]).await;
        r.renamed("herdr", "@w5:p70", "2a8e").await;
        // `/clear`: the same pane takes a new ID, a real-to-real rename. The old ID's names follow it.
        r.replace("claude-code", Role::Harness, vec![claude_code_as("b")]).await;
        r.renamed("herdr", "2a8e", "b").await;
        assert!(r.get("2a8e").await.is_none());
        let b = r.get("b").await.unwrap();
        assert_eq!((b.manager.as_deref(), b.harness_plugin.as_deref()), (Some("herdr"), Some("claude-code")));
        r.replace("herdr", Role::Manager, vec![pane()]).await;
        assert!(r.get("@w5:p70").await.is_none(), "a list taken before it knew the new name lands on b");
        assert!(r.get("b").await.unwrap().manager.is_some());
        // The agent exits; another starts in the same pane, unnamed: it isn't b, and b's end isn't its.
        let e = SessionEnded { session_id: "b".into(), at: Timestamp::now(), how: How::TabClosed };
        r.ended(&e).await;
        r.replace("claude-code", Role::Harness, vec![]).await;
        r.replace("herdr", Role::Manager, vec![pane()]).await;
        let new = r.get("@w5:p70").await.expect("its own record");
        assert!(new.running() && new.harness_plugin.is_none());
        assert!(!r.get("b").await.unwrap().running());
        // Once the manager lists a session under its real ID, the rename's name for it is dropped too.
        let r = Registry::default();
        r.replace("herdr", Role::Manager, vec![pane()]).await;
        r.renamed("herdr", "@w5:p70", "2a8e").await;
        r.replace("herdr", Role::Manager, vec![pane_named()]).await;
        assert!(r.aliases.lock().unwrap().is_empty(), "{:?}", r.aliases.lock().unwrap());
    }

    #[tokio::test]
    async fn a_restarted_session_manager_starts_with_no_names_for_its_panes() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
        r.replace("herdr", Role::Manager, vec![pane()]).await;
        assert!(r.join("herdr", "@w5:p70", "2a8e").await);
        r.plugin_gone("herdr").await;
        // herdr numbers its panes again; w5:p70 now runs another agent, not yet named.
        r.replace("herdr", Role::Manager, vec![info("@w5:p70", "other", json!({"address": "w5:p70", "named": false}))])
            .await;
        assert_eq!(r.get("@w5:p70").await.unwrap().tab(), Some("other"), "its own record");
        let a = r.get("2a8e").await.unwrap();
        assert_eq!((a.manager.as_deref(), a.harness_plugin.as_deref()), (None, Some("claude-code")));
    }

    #[tokio::test]
    async fn a_rename_or_join_never_takes_another_agents_session() {
        crate::test_watchdog::watch();
        let r = Registry::default();
        let gemini = info("g1", "gem", json!({"harness": "gemini", "address": "w9:p1"}));
        r.replace("gemini", Role::Harness, vec![gemini]).await;
        r.replace("herdr", Role::Manager, vec![pane()]).await;
        // A name that led to the pane before stays as it was too.
        r.aliases.lock().unwrap().insert("@w5:p1".into(), ("@w5:p70".into(), "renamed:herdr".into()));
        r.renamed("herdr", "@w5:p70", "g1").await;
        assert!(r.get("@w5:p70").await.is_some(), "left as it was");
        assert_eq!(r.aliases.lock().unwrap().get("@w5:p1").map(|(t, _)| t.as_str()), Some("@w5:p70"));
        assert!(!r.aliases.lock().unwrap().contains_key("@w5:p70"), "no name added for the pane");
        assert_eq!(r.get("g1").await.unwrap().meta.harness.as_deref(), Some("gemini"));
        assert!(!r.join("herdr", "@w5:p70", "g1").await);
        // Nor a session that has a session manager already.
        let r = Registry::default();
        r.replace("claude-code", Role::Harness, vec![claude_code()]).await;
        r.replace("herdr", Role::Manager, vec![pane_named(), info("@w6:p1", "t2", json!({"address": "w6:p1"}))]).await;
        assert!(!r.join("herdr", "@w6:p1", "2a8e").await);
        assert!(r.get("@w6:p1").await.is_some());
    }
}
