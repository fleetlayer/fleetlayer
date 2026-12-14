//! fleetlayer-control: the control plane. It knows every enrolled node and the sessions on it, carries messages
//! between sessions on different nodes, and routes events (webhooks, plugins' events) to the sessions subscribed to
//! their channel. It never holds credentials: node tokens and webhook secrets are stored only as hashes, and secrets
//! of the user's only ever pass through sealed to a node's key.
//!
//! Self-hosted: one binary and a SQLite file. The API and node links listen on one port; webhooks on another, so only
//! that one needs to face the internet.

mod access_map;
mod acl;
mod api;
mod api_outside;
mod app_contract;
mod approvals;
mod approvers;
mod attestation;
mod audit;
mod authz;
mod browser_keys;
mod browser_login;
mod browser_view;
mod chain_approvals;
mod chain_cards;
mod chain_enrolments;
mod chains;
mod checkpoint;
mod commit_summary;
mod ct;
mod db;
mod devices;
mod directory;
mod door;
mod endpoint_config;
mod find;
mod fleet_view;
mod forms;
mod guests;
mod handoffs;
mod handover;
mod hooks;
mod hooks_blocked;
mod icon_images;
mod icon_rules;
mod instructions;
mod interviews;
mod key_log;
mod key_proof;
mod key_subjects;
mod link;
mod link_alerts;
mod me;
mod memory;
mod mentions;
mod new_session;
mod node_floor;
mod node_statements;
mod node_tokens;
mod notifications;
mod notify;
mod outside_agents;
mod outside_inbox;
mod outside_waiting;
mod overflow;
mod pages;
mod pair_asks;
mod pairing;
mod parents;
mod pausing;
mod peer_link;
mod peer_msgs;
mod peers;
mod people;
mod pin_check;
mod plane;
mod plane_root;
mod plugin_calls;
mod policy;
mod policy_files;
mod promotions;
mod proposals;
mod provision;
mod push;
mod readers;
mod readings;
mod reconnecting;
mod relay;
mod revocation;
mod rolling;
mod room;
mod route;
mod say_outcomes;
mod secret_asks;
mod secret_put;
mod security;
mod send_anyway;
mod sends;
mod sensitive;
mod session_rules;
mod settings;
mod shares;
mod signed_policy;
mod signin;
mod starts;
mod status;
mod stepup;
mod streams;
mod summaries;
mod support;
mod tlog;
mod tls;
mod todo;
mod todo_done;
mod unheard;
mod usage;
mod vacuum;
mod watches;
mod windows;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::routing::get;
use clap::{Parser, Subcommand};

use crate::db::{DEFAULT_TENANT, Db, Subscription};

#[derive(Parser)]
#[command(name = "fleetlayer-control", version = fleetlayer_protocol::build::VERSION_LINE, about = "Fleetlayer's control plane")]
struct Cli {
    /// The SQLite database. Default: `~/.local/state/fleetlayer/control/control.db`, where `fleetlayer up` puts it.
    #[arg(long, global = true, env = "FLEETLAYER_CONTROL_DB")]
    db: Option<PathBuf>,
    /// The settings file (`control.yaml`, below): the database and what `serve` would otherwise take as flags. A flag
    /// given as well wins. Default: `~/.config/fleetlayer/control.yaml` when it exists and --db isn't given.
    #[arg(long, global = true, env = "FLEETLAYER_CONTROL_CONFIG")]
    config: Option<PathBuf>,
    /// The tenant (its slug) that people, teams, invites and agents commands act on; the deployment's first tenant
    /// when left out.
    #[arg(long, global = true, env = "FLEETLAYER_TENANT")]
    tenant: Option<String>,
    /// Who is making the change, for the audit log (`admin`, or a person's handle).
    #[arg(long = "as", global = true, default_value = "admin")]
    actor: String,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the control plane.
    Serve {
        /// The API and node links.
        /// Default 127.0.0.1:7600.
        #[arg(long, env = "FLEETLAYER_CONTROL_LISTEN")]
        listen: Option<SocketAddr>,
        /// Webhooks only; the one listener to expose to the internet.
        /// Default 127.0.0.1:7601.
        #[arg(long, env = "FLEETLAYER_CONTROL_HOOKS_LISTEN")]
        hooks_listen: Option<SocketAddr>,
        /// Where outside agents connect (docs/outside-agents.md). Closed unless this or door_listen is set.
        #[arg(long, env = "FLEETLAYER_CONTROL_DOOR_LISTEN")]
        door_listen: Option<SocketAddr>,
        /// A file holding the admin token for the read API, read again every 10 s (emptied or unreadable: the admin token
        /// is refused). Without one, the API refuses every call.
        #[arg(long, env = "FLEETLAYER_CONTROL_ADMIN_TOKEN_FILE")]
        admin_token_file: Option<PathBuf>,
        /// A file holding the secret the audit log's signing key comes from (kept outside the database). Without one,
        /// checkpoints are signed with a public key, which catches accidents but not someone able to edit the database.
        #[arg(long, env = "FLEETLAYER_CONTROL_AUDIT_KEY_FILE")]
        audit_key_file: Option<PathBuf>,
        /// A directory outside the database where the audit log's checkpoint and tiles are published (another disk, a
        /// git checkout, write-once storage). Optional.
        #[arg(long, env = "FLEETLAYER_CONTROL_AUDIT_ANCHOR_DIR")]
        audit_anchor_dir: Option<PathBuf>,
        /// Version 2 policy files the server applies itself, at start and whenever they change (checked every 10 s):
        /// `<tenant>=<path>`, a bare `<path>` for the first tenant, or a folder of `<tenant>.yaml` files. Repeat it
        /// for several (or separate them with commas in the variable). An invalid file is refused and shown in
        /// `/healthz`; the stored policy stays.
        #[arg(long = "policy-file", env = "FLEETLAYER_CONTROL_POLICY_FILE", value_delimiter = ',')]
        policy_files: Vec<policy_files::Source>,
    },
    /// Tenants: add, list, rename (an ID never changes; a slug and name can).
    Tenant {
        #[command(subcommand)]
        command: TenantCommand,
    },
    /// Every person in the deployment (the operator's view), and removing one from all of it.
    Person {
        #[command(subcommand)]
        command: PersonCommand,
    },
    /// The people here: list, change a role, remove.
    #[command(visible_alias = "people")]
    Member {
        #[command(subcommand)]
        command: MemberCommand,
    },
    /// The tenant's teams, which can nest.
    Team {
        #[command(subcommand)]
        command: TeamCommand,
    },
    /// Agents the tenant admits as members.
    Agent {
        #[command(subcommand)]
        command: AgentCommand,
    },
    /// Invites by link to the tenant (also how a person who lost their passkeys gets back in).
    Invite {
        #[command(subcommand)]
        command: InviteCommand,
    },
    /// The audit log of access decisions.
    Audit {
        #[command(subcommand)]
        command: AuditCommand,
    },
    /// Enrol, list and remove nodes.
    Node {
        #[command(subcommand)]
        command: NodeCommand,
    },
    /// Webhook endpoints.
    Endpoint {
        #[command(subcommand)]
        command: EndpointCommand,
    },
    /// Outside agents: a person's agent that runs on none of the plane's machines (an assistant in another app),
    /// addressed `<name>@<label>` and signed in with a key of its own (`docs/outside-agents.md`).
    OutsideAgent {
        #[command(subcommand)]
        command: OutsideAgentCommand,
    },
    /// Subscribe a session (`<tab>@<node>`) to a channel, optionally to one subject on it.
    Subscribe {
        channel: String,
        target: String,
        #[arg(long)]
        subject: Option<String>,
        /// Start the session when an event comes and it isn't running: resume its newest session, or start one in
        /// --cwd. At most once in ten minutes.
        #[arg(long)]
        start: bool,
        /// The folder to start it in (absolute), and the only folder a resumed session may have worked in.
        #[arg(long, requires = "start")]
        cwd: Option<String>,
        /// claude (the default) or codex, for a fresh start.
        #[arg(long, requires = "start")]
        harness: Option<String>,
    },
    Unsubscribe {
        channel: String,
        target: String,
        #[arg(long)]
        subject: Option<String>,
    },
    /// Delete one session's summaries as one node published them (it summarised a session that isn't its own).
    SummariesDelete {
        #[arg(long)]
        node: String,
        #[arg(long)]
        session: String,
    },
    /// Windows of roles with `activation: window` (the admin window): list, open as the person, close early.
    Role {
        #[command(subcommand)]
        command: RoleCommand,
    },
    /// Requests waiting for the person's approval (policy ask: rules).
    Approvals {
        #[command(subcommand)]
        command: ApprovalsCommand,
    },
    /// Pages opened to named people (Share with people), and ending one.
    Shares {
        #[command(subcommand)]
        command: SharesCommand,
    },
    /// The latest connections to tools shared by nodes (the audit log).
    Tools {
        #[arg(long, default_value_t = 30)]
        limit: i64,
    },
    /// API tokens for programs that read the control plane.
    Token {
        #[command(subcommand)]
        command: TokenCommand,
    },
    /// People's own devices (a phone app): each holds a token that acts as that person only.
    Device {
        #[command(subcommand)]
        command: DeviceCommand,
    },
    /// The relay that gives this control plane an https name when it has none (docs/relay.md).
    /// Rewrite the database once so it gives the space pruning frees back to the disk (a database made before this
    /// release, too big for the server to do it at start). Stop the server first; needs free space for a second copy.
    Vacuum,
    Relay {
        #[command(subcommand)]
        command: relay::RelayCommand,
    },
    /// The sign-in service's token (`docs/sso.md`): it reads memberships, redeems invites, asks checks and records
    /// sign-ins, for every tenant, adds a device for someone who has just signed in, and nothing else.
    Signin {
        #[command(subcommand)]
        command: SigninCommand,
    },
    /// Access control: the tenant's policy, who may do what (`docs/access-control.md`).
    Acl {
        #[command(subcommand)]
        command: AclCommand,
    },
    /// The fleet's instructions: text every agent reads, written by each node where its harnesses read their global
    /// instructions (`docs/guides/agent-instructions.md`).
    Instructions {
        #[command(subcommand)]
        command: InstructionsCommand,
    },
    /// Connected fleets: invite another control plane, join one, type its code, list, suspend, resume, remove
    /// (`docs/connected-fleets.md`).
    Peer {
        #[command(subcommand)]
        command: PeerCommand,
    },
    /// Where a channel's events go when nobody subscribes (`fallback <channel> <tab>@<node>`), or where trouble
    /// nobody subscribes to goes on any channel without a fallback (`fallback --trouble <tab>@<node>`, unless
    /// control.yaml sets `trouble_fallback`); `--none` removes one.
    Fallback {
        channel: Option<String>,
        target: Option<String>,
        /// The fleet's fallback for trouble (a tripped alert, failed CI) that reaches no subscriber, on every channel
        /// without a fallback of its own.
        #[arg(long)]
        trouble: bool,
        /// Only for the subjects this matches on the channel: a subject, a whole repository (`owner/repo`) or a
        /// prefix (`visualcihq/*`). It comes before the channel's own fallback and the trouble fallback.
        #[arg(long)]
        subject: Option<String>,
        #[arg(long)]
        none: bool,
    },
}

#[derive(Subcommand)]
enum GuestsCommand {
    /// Open a door (or change its message): any control plane with its link can join as a guest.
    Open {
        door: String,
        /// One line anyone who asks at the door sees.
        #[arg(long)]
        message: Option<String>,
        /// Ask each guest join for a small proof of work, in leading zero bits: 18 by default (a moment for one joining
        /// control plane, much more for a stream of throwaway ones), 24 at most, 0 for none (a door on a private
        /// network).
        #[arg(long)]
        pow: Option<u32>,
        /// The door's interviewer nodes (`intake-1,intake-2`): each is served only an interviewer's methods, whatever
        /// it says about itself. Kept when not given.
        #[arg(long, value_delimiter = ',')]
        interviewers: Option<Vec<String>>,
        /// The model each interview runs on (`sonnet`). Kept when not given.
        #[arg(long)]
        interviewer_model: Option<String>,
        /// The effort each interview runs at (`medium`). Kept when not given.
        #[arg(long)]
        interviewer_effort: Option<String>,
        /// A file with the door's own words for its interviewer (what to find out, what to say), at most 16 KiB:
        /// they come before Fleetlayer's own frame in each interview's first prompt. Kept when not given.
        #[arg(long)]
        interviewer_prompt_file: Option<std::path::PathBuf>,
    },
    /// A node that once said `role: interviewer` stays an interviewer node until this clears it (refused while a
    /// door still names it).
    ClearInterviewer { node: String },
    /// Decline a guest: it's no longer heard, it's told (with --message, or a fixed line), its link closes, its
    /// interview ends (the transcript kept, its node wiped), then it's removed.
    Decline {
        guest: String,
        /// What the guest is told, at most 500 characters.
        #[arg(long)]
        message: Option<String>,
    },
    /// Print an ended interview's transcript (JSONL, as its node handed it back), framed as outside data: the guest
    /// wrote much of it.
    Transcript {
        guest: String,
        /// One JSON object: the framed text and the frame's marks.
        #[arg(long)]
        json: bool,
    },
    /// Stop new guests coming in by a door; those who joined stay.
    Close {
        door: String,
        #[arg(long)]
        message: Option<String>,
    },
    /// The doors, open or closed, and their links.
    List,
}

#[derive(Subcommand)]
enum PeerCommand {
    /// An invite for another control plane to join this one as <name>: pass it to that control plane's admin, who runs
    /// `peer join`.
    Invite {
        name: String,
        /// How long it's good for, in hours (1 by default, 168 at most).
        #[arg(long, default_value_t = 1)]
        hours: i64,
    },
    /// Join the control plane an invite names, calling it <name> here. The codes are confirmed on each control plane's
    /// signer (`fleetlayer-plane-signer peers` and `confirm`), never here.
    Join {
        invite: String,
        name: String,
    },
    /// Join the control plane behind a public door as its guest, from the link its admin gave
    /// (`https://<host>/join/<door>#<plane ID>`): no codes, gone after 48 hours unless they promote you.
    Connect {
        link: String,
        /// What to call that control plane here (the door's name by default).
        #[arg(long)]
        name: Option<String>,
        /// The name to ask that control plane to call this one (it shows as guest-<name>).
        #[arg(long)]
        guest_name: Option<String>,
    },
    /// This control plane's public doors, which other control planes join through as guests with no codes.
    Guests {
        #[command(subcommand)]
        command: GuestsCommand,
    },
    /// The peers and their states; --guests, the guests at doors (candidates).
    List {
        /// Removed peers too.
        #[arg(long)]
        all: bool,
        /// The guests: door, when they joined, messages each way, notes (count and latest), state.
        #[arg(long)]
        guests: bool,
        /// With --guests: the notes' text too, framed as outside data (written from the guest's input).
        #[arg(long, requires = "guests")]
        notes: bool,
        /// With --guests: JSON, notes under writtenFromGuestInput as {outsideData: true, text}.
        #[arg(long, requires = "guests")]
        json: bool,
    },
    /// Promote a guest to collaborator. Only the control plane signer promotes, run as its Unix user: this says whether
    /// it has, or prints the signer's command to run.
    Promote {
        name: String,
    },
    /// Make a collaborator a guest again, here at once and on the control plane signer within a few seconds.
    Demote {
        name: String,
    },
    /// Stop a peer's link without forgetting it.
    Suspend {
        name: String,
        #[arg(long)]
        reason: Option<String>,
    },
    Resume {
        name: String,
    },
    /// Forget a peer's link pin, after rolling it back on purpose: its next handshake links and pins again.
    Unpin {
        name: String,
    },
    /// Remove a peer: its link ends and its pins go; its row stays in the history.
    Remove {
        name: String,
    },
    /// Which of this fleet's agents may message which of a peer's (`docs/connected-fleets.md`).
    Pair {
        #[command(subcommand)]
        command: PairCommand,
    },
    /// Let any agent of a fleet at a trust level message one of this fleet's agents (the front desk).
    Open {
        /// The local agent, `<tab>@<node>`.
        agent: String,
        /// `collaborators`.
        #[arg(long)]
        to: String,
        /// Allow an agent the policy lets reach tools, commands or other sessions, or on a node that shares tools or
        /// commands, receives secrets or holds the control plane signer.
        #[arg(long, requires = "why")]
        allow_privileged: bool,
        /// Allow an agent on a node that runs other sessions: they all count as the agent and are held in with it.
        #[arg(long, requires = "why")]
        allow_shared_node: bool,
        #[arg(long)]
        why: Option<String>,
    },
    /// Stop an agent being open to a trust level.
    Close {
        agent: String,
        #[arg(long)]
        to: String,
    },
}

#[derive(Subcommand)]
enum PairCommand {
    /// Pair one of this fleet's agents with one of a peer's. Both fleets' admins add the pair, each on their own side.
    /// <peer> '' makes a local pair, so an opened agent may write to one of this fleet's sessions.
    Add {
        peer: String,
        /// This fleet's agent, `<tab>@<node>`.
        #[arg(long)]
        local: String,
        /// The peer's agent, `<tab>@<node>` as the peer names it.
        #[arg(long)]
        remote: String,
        /// `start` (may write first), `reply` (only within 24 hours of a message from it) or `none`.
        #[arg(long, default_value = "start")]
        send: String,
        /// Whether the peer's agent may write to this one: yes or no.
        #[arg(long, default_value = "yes", value_parser = ["yes", "no"])]
        receive: String,
        /// Allow a local agent the policy lets reach tools, commands or other sessions, or on a node that shares tools
        /// or commands, receives secrets or holds the control plane signer.
        #[arg(long, requires = "why")]
        allow_privileged: bool,
        /// Allow a local agent on a node that runs other sessions: they all count as the agent and are held in with it.
        #[arg(long, requires = "why")]
        allow_shared_node: bool,
        #[arg(long)]
        why: Option<String>,
    },
    /// The pairs, with each reply window that's open.
    List { peer: Option<String> },
    Remove {
        peer: String,
        #[arg(long)]
        local: String,
        #[arg(long)]
        remote: String,
    },
}

#[derive(Subcommand)]
enum InstructionsCommand {
    /// Set a part's text from a file (`-`: stdin), as a new version every node is sent within seconds.
    Set {
        file: PathBuf,
        /// `everyone` (the default), or `node:<pattern>` for the nodes a pattern matches (`node:build-*`).
        #[arg(long = "for", default_value = "everyone")]
        part: String,
    },
    /// Remove a part. With none left, every node removes what Fleetlayer wrote.
    Clear {
        #[arg(long = "for", default_value = "everyone")]
        part: String,
    },
    /// The parts with their size and about how many tokens each costs, and each node's version; with --node, the text
    /// that node gets.
    Show {
        #[arg(long)]
        node: Option<String>,
    },
    /// The changes, newest first, with who made them.
    History {
        #[arg(long, default_value_t = 20)]
        limit: i64,
    },
    /// Changes agents proposed: waiting ones (--all: every one), each with the approval request to decide it by. A
    /// proposal is approved only with Touch ID, Face ID or a passkey (the dashboard, an approver device), never here.
    Proposals {
        #[arg(long)]
        all: bool,
    },
    /// Sessions whose messages are outside data may propose only when allowed here.
    Proposers {
        #[command(subcommand)]
        command: ProposersCommand,
    },
}

#[derive(Subcommand)]
enum ProposersCommand {
    /// Allow sessions matching a pattern (`<tab>@<node>` with *, or a policy term such as `role:triage`) to propose,
    /// although they read outside data.
    Allow { pattern: String },
    /// Take an allowance away.
    Remove { pattern: String },
    /// The allowances.
    List,
}

#[derive(Subcommand)]
enum ApprovalsCommand {
    /// Pending requests (--all: decided ones too; --held: the approvals that hold now, which `revoke` takes back).
    List {
        #[arg(long, conflicts_with = "held")]
        all: bool,
        #[arg(long)]
        held: bool,
    },
    /// Approve a request: the same agent may do the same thing to the same target for its rule's time, or --for
    /// (`10m`, `2h`, `30d`, `once`).
    Approve {
        id: String,
        #[arg(long = "for")]
        hold: Option<String>,
    },
    /// Refuse a request (it stands for an hour).
    Deny { id: String },
    /// Take back an approval before its time runs out (`list --held` shows them): the agent's next use asks again.
    Revoke { id: String },
}

#[derive(Subcommand)]
enum SharesCommand {
    /// Live shares, newest first (--all: ended ones too).
    List {
        #[arg(long)]
        all: bool,
    },
    /// End a share: the person loses the page at once (unless a rule lets them read it anyway).
    Remove { id: String },
}

#[derive(Subcommand)]
enum RoleCommand {
    /// The windowed roles, their state, and recent windows.
    List,
    /// Open a role's window now, as the person (no approval request): `--for 1h`, at most the role's `longest:`.
    Activate {
        role: String,
        #[arg(long = "for")]
        hold: String,
    },
    /// Close a role's window now: its nodes close its sessions, remove what was delivered and run their hook.
    Deactivate { role: String },
}

#[derive(Subcommand)]
enum AuditCommand {
    /// Check the audit log's Merkle tree, its checkpoints and the published checkpoint. Exits non-zero on any break.
    Verify {
        #[arg(long, env = "FLEETLAYER_CONTROL_AUDIT_KEY_FILE")]
        key_file: Option<PathBuf>,
        #[arg(long, env = "FLEETLAYER_CONTROL_AUDIT_ANCHOR_DIR")]
        anchors: Option<PathBuf>,
    },
    /// The newest decisions.
    Tail {
        #[arg(long, default_value_t = 30)]
        limit: i64,
        /// Only refusals.
        #[arg(long)]
        denied: bool,
    },
}

#[derive(Subcommand)]
enum SigninCommand {
    /// Make the sign-in token and print it (shown once). Making it again replaces it.
    Token {
        #[arg(long, default_value = "signin")]
        name: String,
    },
    /// The sign-in tokens there are.
    Tokens,
    /// Remove a sign-in token: the sign-in service using it stops working.
    Revoke { name: String },
}

#[derive(Subcommand)]
enum TokenCommand {
    /// Add a token and print it (shown once). `read`: every GET and catch-ups, or with --owner only what that person
    /// may read of the fleet and events (and --channel: only those channels); `admin`: everything; `send`: only
    /// sends messages; `approve`: reads and decides approvals and closes role windows, as its --owner (one of the
    /// tenant's admins), with a passkey step-up to open a window; `delegate`: reads like `read`, and decides approvals
    /// and closes windows as the signed-in person a service names (the dashboard), who must be one of the tenant's
    /// admins, with the same step-up for windows; `speak`: only says something in a session and resumes one as the
    /// person a service names, and reads the fleet (a page's chat); `view`: only reads, as the person a service names
    /// (a view-only dashboard), never with its own rights, and is refused every change; `key-log`: reads the key log's
    /// subjects for an unattended key log monitor, and nothing else. Recorded in the audit log.
    Add {
        name: String,
        #[arg(long, default_value = "read")]
        scope: String,
        /// For an approve token: the person (handle) it decides as, one of the tenant's admins. For a read token: the
        /// person it reads as (GET /v1/fleet and /v1/events only, what they may read).
        #[arg(long)]
        owner: Option<String>,
        /// For a read token with --owner: the channels it reads events from, comma-separated (`rooms.*,session.status`).
        #[arg(long, value_delimiter = ',')]
        channel: Option<Vec<String>>,
    },
    List,
    Remove {
        name: String,
    },
}

#[derive(Subcommand)]
enum DeviceCommand {
    /// Add a device for a person and print its token (shown once): for a device that can't sign in itself. The
    /// sign-in service adds one when a person signs in from the app. Recorded in the audit log.
    /// Without a handle, the fleet's owner (made an admin called --owner if nobody has joined yet), as `pair` does.
    Add {
        /// The person's handle.
        handle: Option<String>,
        #[arg(long, default_value = "owner")]
        owner: String,
        /// What they'll see it listed as.
        #[arg(long)]
        label: String,
    },
    /// A person's devices.
    List {
        /// The person's handle.
        handle: String,
    },
    /// Remove a device by its ID: its token stops working at once.
    Remove { id: String },
    /// Print a one-time code (10 minutes) that pairs a phone with a person, the fleet's owner when none is named (made
    /// an admin called --owner if nobody has joined yet). `fleetlayer up` shows it as a QR code.
    Pair {
        handle: Option<String>,
        #[arg(long, default_value = "owner")]
        owner: String,
    },
}

#[derive(Subcommand)]
enum AclCommand {
    /// Apply a version 2 policy file (`docs/access-control.md`) to the tenant (--tenant), printing what changed.
    /// Running it again changes nothing.
    Apply {
        file: PathBuf,
        /// Print what would change without changing it.
        #[arg(long)]
        check: bool,
    },
    /// The decision for one request in a tenant (--tenant), and the rules behind it: membership first, then the
    /// tenant's stored policy, or --policy <file>. People (`person:<handle>`) are decided with their teams and role.
    Explain {
        #[arg(long)]
        from: String,
        #[arg(long)]
        can: String,
        #[arg(long)]
        to: String,
        /// Treat it as a reply to a message `to` sent `from` within 24 hours.
        #[arg(long)]
        reply: bool,
        #[arg(long)]
        policy: Option<PathBuf>,
    },
    /// Check a file of expected decisions (`[{from, can, to, expect: allow|deny}]`) against a policy file. Decided in
    /// the control plane's tenant (--tenant), with its members, teams and nodes' owners, when its database is there
    /// (--db, or the default one); otherwise, or with --offline, in a tenant made up from each case, where the nodes a
    /// case names are its `owner`'s. A case gives a person's `role` (admin or member) and `teams`, and who owns the
    /// nodes (`owner`). Exits non-zero on any mismatch: run it in CI.
    Test {
        cases: PathBuf,
        #[arg(long)]
        policy: PathBuf,
        /// Never read a database: decide in a tenant made up from each case.
        #[arg(long)]
        offline: bool,
    },
    /// Suggest the smallest `only` rules that allow what each subject actually did (messages and tool connections).
    Suggest {
        /// How far back to look, in days.
        #[arg(long, default_value_t = 7)]
        days: i64,
        /// One rule per session rather than per node.
        #[arg(long)]
        per_session: bool,
    },
    /// Print the policy that decides: the applied one, else the built-in default.
    Show,
    /// Remove the applied policy, so the built-in default decides again.
    Unapply,
    /// Recent refusals and what audit rules would have refused.
    Log {
        #[arg(long, default_value_t = 30)]
        limit: i64,
    },
}

#[derive(Subcommand)]
enum NodeCommand {
    /// Enrol a node and print its token (shown once; enrolling again replaces it). Its agents are admitted to the
    /// tenant (`--tenant`) unless `--no-admit`. Without `--owner`, it's the tenant's one person's when it has exactly
    /// one; with several, say whose it is (or `--no-owner`).
    Add {
        name: String,
        /// Its owner: a person (ID or handle), `team:<name>` or `tenant`.
        #[arg(long, conflicts_with = "no_owner")]
        owner: Option<String>,
        /// Enrol it with no owner: nobody signed in reads it until one is set (`node owner`).
        #[arg(long)]
        no_owner: bool,
        #[arg(long)]
        no_admit: bool,
        /// Print a one-time join token instead of the node token: the machine trades it for its own at its first
        /// contact (a fresh or recreated box: docs/guides/recreated-machines.md).
        #[arg(long)]
        join_token: bool,
        /// How long the join token lasts (1m to 24h).
        #[arg(long = "for", default_value = "1h", requires = "join_token")]
        for_: String,
    },
    /// Print a one-time join token for a node (replacing an unused one): a fresh or recreated machine trades it for its
    /// own token at its first contact, and pins its key. The machine's old token stops working then.
    JoinToken {
        name: String,
        /// How long it lasts (1m to 24h).
        #[arg(long = "for", default_value = "1h")]
        for_: String,
    },
    /// Give a node a new token. A linked node is sent it over its link and keeps it; the old one stops only once it
    /// has (this waits up to a minute and says where it stands). With `--print`, the old token stops now and the new
    /// one is printed, to put on the machine by hand.
    RotateToken {
        name: String,
        #[arg(long)]
        print: bool,
    },
    List,
    Remove {
        name: String,
    },
    /// Set or transfer a node's owner: a person (ID or handle), `team:<name>`, `tenant`, or `none`.
    Owner {
        name: String,
        owner: String,
    },
}

#[derive(Subcommand)]
enum TenantCommand {
    Add {
        slug: String,
        #[arg(long)]
        name: Option<String>,
    },
    List,
    Rename {
        slug: String,
        new_slug: String,
        #[arg(long)]
        name: Option<String>,
    },
}

#[derive(Subcommand)]
enum PersonCommand {
    List,
    /// Add someone who never signs in, for a test rig or an automation: role `automation`, in no team, with no way
    /// to sign in at all, acted as only through a device token you issue (`device add <handle>`), and given only what
    /// rules naming `person:<handle>` give them.
    Add {
        handle: String,
        /// Their display name. Default: the handle.
        #[arg(long)]
        name: Option<String>,
    },
    /// Remove a person from every tenant and take their own nodes offline (team and tenant nodes stay).
    Remove {
        id: String,
    },
    /// Set a person's email address, which the sign-in service gives to services that ask for it, as verified (so
    /// set only an address you know is theirs), or with --clear remove it. Security emails go there too.
    Email {
        /// The person's ID (person list), or their handle in the tenant.
        id: String,
        #[arg(required_unless_present = "clear")]
        address: Option<String>,
        #[arg(long, conflicts_with = "address")]
        clear: bool,
    },
}

#[derive(Subcommand)]
enum MemberCommand {
    List,
    Role {
        handle: String,
        role: String,
    },
    /// Remove a member (their handle stays reserved; their own nodes' agents lose this tenant).
    Remove {
        handle: String,
    },
}

#[derive(Subcommand)]
enum TeamCommand {
    Add {
        name: String,
        #[arg(long)]
        parent: Option<String>,
    },
    Remove {
        name: String,
    },
    List,
    /// Add someone to a team, or with --remove take them out.
    Member {
        team: String,
        handle: String,
        #[arg(long)]
        maintainer: bool,
        #[arg(long)]
        remove: bool,
    },
}

#[derive(Subcommand)]
enum AgentCommand {
    /// Admit an agent, or a pattern of them (`finances@laptop`, `*@laptop`).
    Admit {
        pattern: String,
    },
    Remove {
        pattern: String,
    },
    /// The admitted patterns, and whether each may also be a member elsewhere (never where).
    List,
}

#[derive(Subcommand)]
enum InviteCommand {
    /// Make an invite and print its code (shown once).
    Add {
        #[arg(long)]
        handle: String,
        #[arg(long, default_value = "member")]
        role: String,
        #[arg(long = "team")]
        teams: Vec<String>,
        /// An existing person (recovery, or someone who already has an account).
        #[arg(long)]
        person: Option<String>,
        /// A machine (node) to hand over when they join: its owner becomes them. Repeat for several.
        #[arg(long = "node")]
        nodes: Vec<String>,
    },
    List,
    /// Revoke the open invites for a handle.
    Revoke {
        handle: String,
    },
    /// Use an invite from the command line (until a sign-in service does it).
    Redeem {
        code: String,
        /// Someone new, with this display name.
        #[arg(long = "new", conflicts_with = "person")]
        new: Option<String>,
        /// A person who already has an account.
        #[arg(long)]
        person: Option<String>,
    },
}

/// A change to an endpoint's settings; with none given, they're shown.
#[derive(clap::Args, Debug, Default)]
struct ConfigArgs {
    /// Start from no settings.
    #[arg(long)]
    clear: bool,
    /// auto, generic, github, alertmanager, sentry, circleci or postmark.
    #[arg(long)]
    reader: Option<String>,
    /// Keep only deliveries where `<path>=<value>[|<value>…]` (or `!=`); repeat for more. Replaces the filters.
    #[arg(long = "filter")]
    filters: Vec<String>,
    /// Remove every filter.
    #[arg(long, conflicts_with = "filters")]
    no_filters: bool,
    /// Remove the endpoint's parser (agents attach one with `fleetlayer endpoint parser set`).
    #[arg(long)]
    no_parser: bool,
    /// The subject template, `{<path>}` filled from the body (an empty string removes it).
    #[arg(long)]
    subject: Option<String>,
    /// The summary template.
    #[arg(long)]
    summary: Option<String>,
    /// The repeat-key template: events with the same key arrive once.
    #[arg(long)]
    repeat_key: Option<String>,
}

impl ConfigArgs {
    fn change(self) -> endpoint_config::ConfigChange {
        endpoint_config::ConfigChange {
            clear: self.clear,
            reader: self.reader,
            filters: if self.no_filters { Some(vec![]) } else { (!self.filters.is_empty()).then_some(self.filters) },
            subject: self.subject,
            summary: self.summary,
            repeat_key: self.repeat_key,
            parser: self.no_parser.then(String::new),
        }
    }

    fn is_empty(&self) -> bool {
        !self.clear
            && !self.no_filters
            && !self.no_parser
            && self.reader.is_none()
            && self.filters.is_empty()
            && self.subject.is_none()
            && self.summary.is_none()
            && self.repeat_key.is_none()
    }
}

#[derive(Subcommand)]
enum OutsideAgentCommand {
    /// Add an outside agent and print its key, shown once.
    Add {
        /// Its address, `<name>@<label>` (`kiwi@muse`). The label is yours to choose, but can't be a machine's name,
        /// one a machine had, or a connected fleet's.
        address: String,
        /// The person it acts for: `person:<handle>`.
        #[arg(long)]
        owner: String,
        /// What its messages say it is ("Kiwi, Masha's Muse agent"). Default: "<name>, <person>'s outside agent".
        #[arg(long)]
        title: Option<String>,
    },
    /// Give an outside agent a new key, printed once. Its old key stops working at once.
    Rotate { address: String },
    /// Remove an outside agent. Its key stops working at once.
    Remove { address: String },
    /// Every outside agent, with its person and title. Keys are never shown again.
    List,
    /// The answers waiting in an outside agent's inbox, oldest first (kept 14 days).
    Inbox {
        address: String,
        /// Only answers after this one (an answer's number, as listed).
        #[arg(long, default_value_t = 0)]
        after: i64,
    },
}

#[derive(Subcommand)]
enum EndpointCommand {
    /// Add an endpoint and print its path (with its secret, shown once).
    Add {
        #[arg(long)]
        label: String,
        #[arg(long)]
        channel: String,
        /// A file holding the secret the sender signs deliveries with (GitHub's webhook "Secret", a Sentry
        /// integration's client secret, a CircleCI webhook's secret): deliveries without a signature that verifies
        /// are refused.
        #[arg(long)]
        secret_file: Option<PathBuf>,
        /// Deliver every action of a GitHub workflow run (requested, in_progress), not only completed ones, and
        /// CircleCI's successes, not only failures.
        #[arg(long)]
        all_actions: bool,
        /// The reader: auto (by each delivery's headers and shape, the default), generic, github, alertmanager,
        /// sentry, circleci or postmark.
        #[arg(long)]
        reader: Option<String>,
        /// The node whose agents may change its settings and attach a parser (with `write` on endpoint:<label>).
        #[arg(long)]
        owner: Option<String>,
    },
    /// Give an endpoint to a node's agents (they may change its settings and attach a parser), or take it back.
    Owner {
        /// Its ID or label.
        endpoint: String,
        #[arg(conflicts_with = "clear", required_unless_present = "clear")]
        node: Option<String>,
        #[arg(long)]
        clear: bool,
    },
    /// Remove an endpoint: its URL stops working at once. The events it brought in stay.
    Remove {
        id: String,
    },
    /// Give an endpoint a new URL (a new path secret, printed once); the old URL stops working at once. Its signing
    /// secret, label and channel stay.
    Rotate {
        id: String,
    },
    /// Set an existing endpoint's signing secret from a file, or remove it with --clear.
    Secret {
        id: String,
        #[arg(long, conflicts_with = "clear", required_unless_present = "clear")]
        secret_file: Option<PathBuf>,
        #[arg(long)]
        clear: bool,
    },
    /// Show or change an endpoint's reader, filters and templates (`fleetlayer endpoint config` for agents).
    Config {
        /// Its ID or label.
        endpoint: String,
        #[command(flatten)]
        change: ConfigArgs,
    },
    List,
}

pub struct App {
    pub db: Db,
    pub links: link::Links,
    pub hook_limits: hooks::Limits,
    /// The admin token's hash, re-read from its file (`revocation::AdminToken`).
    pub admin_token_hash: revocation::AdminToken,
    pub streams: streams::Streams,
    pub authz: authz::Authz,
    pub audit: audit::Audit,
}

/// An `App` for an admin command run as its own process: the database, no links. Access decisions read the policy kept
/// in the database (`acl apply`), not a server's `--policy-file`.
fn cli_app(db: &db::Db) -> App {
    App {
        db: db.clone(),
        links: link::Links::default(),
        hook_limits: hooks::Limits::default(),
        admin_token_hash: Default::default(),
        streams: streams::Streams::default(),
        authz: authz::Authz::default(),
        audit: audit::Audit::new(None),
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr) // stdout carries tokens and invite codes that scripts capture
        .with_ansi(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("FLEETLAYER_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let mut cli = Cli::parse();
    let settings = settings::Settings::load(cli.config.as_deref(), cli.db.is_some())?;
    handoffs::keep_for(settings.handoff_days.unwrap_or(handoffs::DEFAULT_DAYS));
    status::keep_events_for(settings.event_days.unwrap_or(status::DEFAULT_EVENT_DAYS));
    api::signin_is(settings.signin.clone());
    api::dashboard_is(settings.dashboard_address()?);
    support::configure(settings.support.clone());
    api::other_names_are(settings.other_names.clone());
    pausing::configure(settings.pausing.clone());
    overflow::configure(settings.overflow.clone());
    reconnecting::configure(settings.reconnect_minutes);
    plane::configure(settings.plane_signer.clone());
    push::configure(settings.push_relays.clone());
    summaries::seal(settings.sealed_summaries);
    route::seal_names(settings.sealed_names);
    signed_policy::require_everywhere(settings.signed_policy);
    chains::configure(settings.device_chains);
    peers::configure(settings.peer_address.clone(), settings.peer_private_addresses);
    node_tokens::trust_proxies(settings.trusted_proxies.clone());
    unheard::configure(settings.trouble_fallback.clone());
    if cli.db.is_none() {
        cli.db = settings.db.clone();
    }
    // `acl test` decides in the real tenant when the control plane's database is there, read only; with --offline, or
    // with no database named and none at the default place (CI in a clean checkout), it reads only its files.
    let acl_test = matches!(&cli.command, Command::Acl { command: AclCommand::Test { .. } });
    let offline = matches!(&cli.command, Command::Acl { command: AclCommand::Test { offline: true, .. } });
    let read_only = reads_only(&cli.command);
    let open = |p: PathBuf| async move { if read_only { db::open_read_only(&p).await } else { db::open(&p).await } };
    let db_path = match &cli.db {
        _ if offline => None,
        // A throwaway --db that doesn't exist yet (a deployer's validation script in a temp folder): offline, as
        // `acl test` always decided before it read the real tenant.
        Some(p) if acl_test && !p.exists() => {
            eprintln!("No control plane database at {}.", p.display());
            None
        }
        Some(p) => Some(p.clone()),
        None => {
            let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
            let path = default_db(&home);
            if acl_test && !path.exists() {
                None
            } else {
                // An admin command run from the wrong folder mustn't quietly start an empty control plane.
                anyhow::ensure!(
                    path.exists() || matches!(cli.command, Command::Serve { .. }),
                    "no control plane database at {} (pass --db, or set FLEETLAYER_CONTROL_DB)",
                    path.display()
                );
                Some(path)
            }
        }
    };
    if let Command::Relay { command } = &cli.command {
        return relay::command(command, settings.tls.as_ref(), db_path.as_deref()).await;
    }
    let db = match &db_path {
        None => db::open_memory().await?,
        Some(p) => open(p.clone()).await?,
    };
    // Once on, kept in the database: the file can't turn it off again (sc-10981).
    let serving = matches!(cli.command, Command::Serve { .. });
    chain_approvals::settle(
        &db,
        settings.chain_approvals,
        settings.device_chains,
        !read_only && db_path.is_some(),
        serving,
    )
    .await?;
    let t = DEFAULT_TENANT;
    match cli.command {
        Command::Serve {
            listen,
            hooks_listen,
            door_listen,
            admin_token_file,
            audit_key_file,
            audit_anchor_dir,
            policy_files,
        } => {
            let listen = listen.or(settings.listen).unwrap_or(([127, 0, 0, 1], 7600).into());
            let hooks_listen = hooks_listen.or(settings.hooks_listen).unwrap_or(([127, 0, 0, 1], 7601).into());
            let admin_token_file = admin_token_file.or(settings.admin_token_file.clone());
            let audit_key_file = audit_key_file.or(settings.audit_key_file.clone());
            let audit_anchor_dir = audit_anchor_dir.or(settings.audit_anchor_dir.clone());
            let policy_files = if policy_files.is_empty() { settings.policy_files.clone() } else { policy_files };
            let moved_to = db_path.as_deref().and_then(|p| p.parent()).map(|d| d.join(settings::MOVED_TO));
            attestation::configure(settings.attestation.clone(), db_path.as_deref().and_then(|p| p.parent()));
            if let Some(dir) = db_path.as_deref().and_then(|p| p.parent()) {
                let proof = dir.join(settings::PROOF);
                // A proof is only needed while nodes switch over: one older than a day is from a move long done.
                if std::fs::metadata(&proof)
                    .and_then(|m| m.modified())
                    .is_ok_and(|t| t.elapsed().unwrap_or_default() > Duration::from_secs(86_400))
                {
                    let _ = std::fs::remove_file(&proof);
                }
                let _ = PROOF_FILE.set(proof);
            }
            // Written by a move while this copy runs; one left from before this start is stale (a move that died).
            if let Some(f) = moved_to.as_deref().filter(|f| f.exists()) {
                tracing::warn!(file = %f.display(), "removing a moved-to file left by an unfinished move");
                let _ = std::fs::remove_file(f);
            }
            authz::record_sealing(&db, settings.sealed_names).await?;
            // Before it listens, so nothing waits behind the rewrite (sc-12254).
            if let Err(e) = vacuum::at_start(&db).await {
                tracing::warn!("couldn't turn on incremental auto_vacuum: {e:#}");
            }
            let audit_key = read_key(audit_key_file.as_deref())?;
            anyhow::ensure!(
                audit_key.is_some() || settings.audit_witnesses.is_empty(),
                "audit_witnesses needs audit_key_file: without its own key, anyone can sign checkpoints for this log \
                 and send witnesses another history first"
            );
            let admin_token_hash = match admin_token_file {
                Some(f) => revocation::AdminToken::from_file(f)?,
                None => revocation::AdminToken::default(),
            };
            let app = Arc::new(App {
                db,
                links: link::Links::default(),
                hook_limits: hooks::Limits::default(),
                admin_token_hash,
                streams: streams::Streams::default(),
                authz: authz::Authz::default(),
                audit: audit::Audit::new(audit_key.clone())
                    .with_anchors(audit_anchor_dir.clone())
                    .with_witnesses(settings.audit_witnesses.clone())
                    .with_retention(audit_retention(&settings)),
            });
            if audit_key.is_none() {
                tracing::warn!(
                    "no --audit-key-file: the audit log's checkpoints are signed with a public key, not a secret one"
                );
            }
            tokio::spawn(audit::run(app.clone(), audit_anchor_dir));
            key_log::start(read_key(settings.key_log_key_file.as_deref())?, &settings, app.db.clone())?;
            // Version 1's leaves first, so a head they hold isn't backfilled as one taken before the log. In the
            // background: the plane answers meanwhile, and the log takes no new record until it's done
            // (`key_log::append_to`).
            tokio::spawn({
                let app = app.clone();
                async move {
                    // Then a log older than markers names what it logged late (sc-11949), then the heads taken
                    // before the log, each with its marker; then backfill closes and the log takes new records.
                    if let Err(e) = key_log::rebuild(&app).await {
                        tracing::error!("key log: logging version 1's leaves again: {e:#}");
                        key_log::log().failed(format!("logging version 1's key log leaves again: {e:#}"));
                    } else if let Err(e) = key_log::transition(&app).await {
                        tracing::error!("key log: naming the leaves it logged late before markers: {e:#}");
                        key_log::log()
                            .failed(format!("naming the key log's late leaves in its transition block: {e:#}"));
                    } else if let Err(e) = key_log::backfill(&app).await {
                        tracing::error!("key log: backfilling heads taken before it existed: {e:#}");
                        key_log::log().failed(format!("backfilling heads taken before the key log existed: {e:#}"));
                    } else if let Err(e) = key_log::close_backfill(&app).await {
                        tracing::error!("key log: closing backfill: {e:#}");
                        key_log::log().failed(format!("closing the key log's backfill: {e:#}"));
                    }
                }
            });
            tokio::spawn(starts::run(app.clone()));
            // Every node's sessions are listed as reconnecting until it links: a client waiting hears when they go.
            reconnecting::touch_at(&app, db::now_ms() + reconnecting::grace());
            tokio::spawn(link::sync_approved(app.clone()));
            tokio::spawn(windows::run(app.clone()));
            tokio::spawn(instructions::run(app.clone()));
            tokio::spawn(node_tokens::run(app.clone()));
            tokio::spawn(revocation::run(app.clone()));
            tokio::spawn(revocation::run_admin_reload(app.clone()));
            tokio::spawn(streams::run_recheck(app.clone()));
            tokio::spawn(checkpoint::run(app.db.clone()));
            tokio::spawn(status::prune_events(app.clone()));
            tokio::spawn(outside_waiting::run(app.clone()));
            tokio::spawn(status::resume_pending(app.clone()));
            push::start(app.clone());
            tokio::spawn(watches::run(app.clone()));
            tokio::spawn(pausing::run(app.clone()));
            tokio::spawn(room::run(app.clone()));
            tokio::spawn(approvers::run(app.clone()));
            tokio::spawn(devices::run(app.clone()));
            tokio::spawn(chain_enrolments::run(app.clone()));
            tokio::spawn(attestation::run(app.clone()));
            plane::load_pinned(&app.db).await?;
            plane_root::load_standing(settings.setup_code_hash_file.as_deref())?;
            for node in node_tokens::join_at_start(&app, db::DEFAULT_TENANT, &settings.join_at_start).await? {
                tracing::info!(node, "added from join_at_start: it joins with its one-time token");
            }
            if let Some((name, file)) = &settings.view_token_at_start {
                db::view_token_at_start(&app.db, db::DEFAULT_TENANT, name, file).await?;
            }
            tokio::spawn(plane::run(app.clone()));
            tokio::spawn(push::run_key(app.clone()));
            tokio::spawn(peers::run(app.clone()));
            tokio::spawn(peer_link::run_dialler(app.clone()));
            peer_msgs::reconcile(&app.db).await;
            tokio::spawn(peer_msgs::run(app.clone()));
            tokio::spawn(hooks::run_deadlines(app.clone()));
            if !policy_files.is_empty() {
                // Applied before the server answers, so it never decides with an older policy than the file's.
                policy_files::apply_all(&app, &policy_files).await;
                tokio::spawn(policy_files::run(app.clone(), policy_files));
            }
            // Session names sealed under a policy that names sessions one by one: the plane couldn't hold its rules, so it
            // doesn't start (sc-9581). Checked after the policy files, so a file made fit for sealing in the same change
            // is what's checked.
            if settings.sealed_names {
                for t in people::tenants(&app.db).await? {
                    if let Some(text) = authz::stored(&app.db, &t.id).await? {
                        // Unsigned rules for single sessions don't stop the plane: they grant nothing, and /healthz
                        // says so (`session_rules::problems`).
                        authz::sealing_allows(&app.db, &t.id, &text, true)
                            .await
                            .map_err(|e| anyhow::anyhow!("tenant {}: {e}", t.id))?;
                    }
                    readings::warn_anchoring_gaps(&app.db, &t.id).await?;
                }
            }
            let tls = tls::start(settings.tls.as_ref(), &app.db, db_path.as_deref()).await?;
            let door = door_listen.or(settings.door_listen).map(|a| (a, settings.door_trusted_proxies.clone()));
            serve(app, listen, hooks_listen, door, moved_to, tls).await
        }
        Command::Node { command: NodeCommand::Add { name, owner, no_owner, no_admit, join_token, for_ } } => {
            let tenant = people::tenant_or_first(&db, cli.tenant.as_deref()).await?;
            if let Some(why) = provision::reserved_refusal(&db, t, &name).await? {
                anyhow::bail!(why);
            }
            let owner = match &owner {
                Some(o) => Some(people::resolve_owner(&db, &tenant.id, o).await?),
                None if no_owner => None,
                None => match people::owner_at_enrolment(&db, &tenant.id).await? {
                    people::EnrolOwner::Nobody => {
                        eprintln!(
                            "Nobody has signed up yet: the node has no owner. The first admin to sign up owns it."
                        );
                        None
                    }
                    people::EnrolOwner::Only(owner, handle) => {
                        eprintln!("Owned by person:{handle} (the only person here); --owner says otherwise.");
                        Some(owner)
                    }
                    people::EnrolOwner::Ask => anyhow::bail!(
                        "say whose node {name} is, since it decides who may read it: --owner <handle>, \
                         --owner team:<name>, --owner tenant, or --no-owner"
                    ),
                },
            };
            let token = db::enrol(&db, t, &name).await?;
            people::node_enrolled(&db, t, &name, &cli.actor).await?;
            if let Some(o) = &owner {
                people::node_owner(&db, t, &name, Some(o), &cli.actor, &tenant.id).await?;
            }
            if !no_admit && owner.as_ref().and_then(|o| o.tenant()).is_none() {
                people::agent_admit(&db, &tenant.id, &format!("*@{name}"), &cli.actor).await?;
            }
            if join_token {
                let ms = policy::parse_duration_ms(&for_)?;
                let join = node_tokens::join_token(&db, t, &name, ms, &cli.actor).await?;
                println!("{join}");
                eprintln!(
                    "Node {name} enrolled. Put the join token above in the machine's token file; it trades it for its \
                     own token at its first contact, once, until {}.",
                    node_tokens::when(db::now_ms() + ms)
                );
                return Ok(());
            }
            println!("{token}");
            eprintln!("Node {name} enrolled. Put the token above in the node's token file; it isn't shown again.");
            Ok(())
        }
        Command::Node { command: NodeCommand::JoinToken { name, for_ } } => {
            if let Some(why) = provision::reserved_refusal(&db, t, &name).await? {
                anyhow::bail!(why);
            }
            let ms = policy::parse_duration_ms(&for_)?;
            let join = node_tokens::join_token(&db, t, &name, ms, &cli.actor).await?;
            node_tokens::record(
                &db,
                t,
                "node.join_token",
                &name,
                format!("{} made a join token for {name}, until {}", cli.actor, node_tokens::when(db::now_ms() + ms)),
            )
            .await;
            println!("{join}");
            eprintln!(
                "A join token for {name}, once, until {}. Put it in the machine's token file: it trades it for its own \
                 token and pins its key, and the token {name} has now stops working then. A newer join token replaces \
                 this one.",
                node_tokens::when(db::now_ms() + ms)
            );
            Ok(())
        }
        Command::Node { command: NodeCommand::RotateToken { name, print } } => {
            if print {
                let token = node_tokens::rotate_now(&db, t, &name).await?;
                node_tokens::record(
                    &db,
                    t,
                    "node.token_rotated",
                    &name,
                    format!("{name}'s token was replaced by {} (--print): the old one stopped working", cli.actor),
                )
                .await;
                println!("{token}");
                eprintln!(
                    "{name}'s token above replaces its old one, which stopped working now: a node still holding it is \
                     cut off until the new one is in its token file. Its OpenBao confirmation stays."
                );
                return Ok(());
            }
            let at = node_tokens::request_rotation(&db, t, &name, &cli.actor).await?;
            eprintln!("Asked the control plane to rotate {name}'s token; waiting for the node to keep it…");
            let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
            loop {
                let r = node_tokens::latest(&db, t, &name).await?.filter(|r| r.requested_at == at);
                match r.as_ref().map(|r| r.state.as_str()) {
                    Some("done") => {
                        println!("{name} has its new token, and its old one no longer works.");
                        return Ok(());
                    }
                    Some("failed" | "timed_out") => anyhow::bail!(
                        "{name}'s token wasn't rotated: {}. Its old token still works.",
                        r.and_then(|r| r.problem).unwrap_or_default()
                    ),
                    _ if std::time::Instant::now() >= until => {
                        let sent = r.as_ref().is_some_and(|r| r.state == "sent");
                        println!(
                            "{}. Its old token still works meanwhile. The rotation times out at {}; `fleetlayer admin \
                             node list` shows where it stands, and `node rotate-token {name} --print` cuts the old \
                             token off now.",
                            if sent {
                                format!(
                                    "{name} was sent its new token and hasn't confirmed yet: whichever it links with next stays"
                                )
                            } else {
                                format!("{name} isn't linked: it's sent the new token when it links")
                            },
                            node_tokens::when(at + node_tokens::ROTATE_TIMEOUT_MS)
                        );
                        return Ok(());
                    }
                    _ => tokio::time::sleep(std::time::Duration::from_millis(500)).await,
                }
            }
        }
        Command::Node { command: NodeCommand::List } => {
            for n in db::nodes(&db, t).await? {
                let seen = n.last_seen_at.and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok());
                let owner = people::owner_of_node(&db, t, &n.name).await?.map(|o| o.stored());
                println!(
                    "{:<20} {:<16} {:<10} {:<28} {}",
                    n.name,
                    n.machine.unwrap_or_default(),
                    n.version.unwrap_or_default(),
                    owner.unwrap_or_else(|| "no owner".into()),
                    seen.map(|s| format!("last seen {s}")).unwrap_or_else(|| "never linked".into())
                );
                // A token rotation that hasn't finished, said plainly: the node's old token still works meanwhile.
                if let Some(r) = node_tokens::latest(&db, t, &n.name).await? {
                    match r.state.as_str() {
                        "pending" => println!(
                            "    token rotation asked for at {}: sent when it links",
                            node_tokens::when(r.requested_at)
                        ),
                        "sent" => println!(
                            "    token rotation sent at {}, not confirmed yet",
                            node_tokens::when(r.requested_at)
                        ),
                        "timed_out" => println!(
                            "    token rotation of {} timed out: {}",
                            node_tokens::when(r.requested_at),
                            r.problem.unwrap_or_default()
                        ),
                        _ => {}
                    }
                }
            }
            if let Some(note) = people::ownerless_note(&people::ownerless_that_matter(&db, t).await?) {
                eprintln!("{note}");
            }
            Ok(())
        }
        Command::Node { command: NodeCommand::Owner { name, owner } } => {
            let tenant = people::tenant_or_first(&db, cli.tenant.as_deref()).await?;
            let owner_name = owner.clone();
            let owner = match owner.as_str() {
                "none" => None,
                o => Some(people::resolve_owner(&db, &tenant.id, o).await?),
            };
            let to = owner.as_ref().map_or("nobody".into(), |_| owner_name.clone());
            let warn = handover::left_behind(&db, t, &name, (&to, owner.as_ref())).await?;
            people::node_owner(&db, t, &name, owner.as_ref(), &cli.actor, &tenant.id).await?;
            println!("{name} now belongs to {}.", owner.map(|o| o.stored()).unwrap_or_else(|| "nobody".into()));
            warn.into_iter().for_each(|w| eprintln!("Note: {w}"));
            Ok(())
        }
        Command::Tenant { command } => match command {
            TenantCommand::Add { slug, name } => {
                let tn = people::tenant_add(&db, &slug, name.as_deref().unwrap_or(&slug), &cli.actor).await?;
                println!("Tenant {} added (ID {}).", tn.slug, tn.id);
                Ok(())
            }
            TenantCommand::List => {
                for tn in people::tenants(&db).await? {
                    println!("{:<20} {:<22} {}", tn.slug, tn.id, tn.name);
                }
                Ok(())
            }
            TenantCommand::Rename { slug, new_slug, name } => {
                people::tenant_rename(&db, &slug, &new_slug, name.as_deref(), &cli.actor).await?;
                println!("Renamed {slug} to {new_slug}; its ID and everything in it are unchanged.");
                Ok(())
            }
        },
        Command::Person { command } => match command {
            PersonCommand::List => {
                for p in people::people(&db).await? {
                    println!(
                        "{:<24} {:<30} {} tenants{}{}",
                        p.id,
                        p.display_name,
                        p.tenants,
                        p.email.map(|e| format!(", {e}")).unwrap_or_default(),
                        if p.sign_in { "" } else { ", never signs in (device tokens only)" }
                    );
                }
                Ok(())
            }
            PersonCommand::Add { handle, name } => {
                let tenant = people::tenant_or_first(&db, cli.tenant.as_deref()).await?;
                let id = people::person_add(&db, &tenant.id, &handle, name.as_deref(), &cli.actor).await?;
                println!(
                    "Added {handle} ({id}), who never signs in: role automation, in no team. Only rules that name \
                     person:{handle} give them anything (no role or team rule, and no default for people or admins). \
                     Give them a device token with `fleetlayer admin device add {handle} --label <what it's for>` \
                     and keep it where no agent can read it (another Unix user)."
                );
                Ok(())
            }
            PersonCommand::Email { id, address, clear } => {
                let address = if clear { None } else { address };
                // A handle (nathan) names the tenant's member; anything that's a person's ID stays as it is.
                let id = match people::people(&db).await?.iter().any(|p| p.id == id) {
                    true => id,
                    false => {
                        let tenant = people::tenant_or_first(&db, cli.tenant.as_deref()).await?;
                        let found: Option<String> = sqlx::query_scalar(
                            "SELECT person FROM members WHERE tenant = ? AND handle = ? AND removed_at IS NULL",
                        )
                        .bind(&tenant.id)
                        .bind(id.trim_start_matches("person:").trim_start_matches('@'))
                        .fetch_optional(&db)
                        .await?;
                        found.ok_or_else(|| {
                            anyhow::anyhow!("no person {id}: give a person's ID (person list) or a member's handle")
                        })?
                    }
                };
                people::person_email(&db, &id, address.as_deref(), &cli.actor).await?;
                match address {
                    Some(a) => println!("{id}'s email is now {a}."),
                    None => println!("{id} has no email now."),
                }
                Ok(())
            }
            PersonCommand::Remove { id } => {
                let nodes = people::person_remove(&db, &id, &cli.actor).await?;
                println!(
                    "Removed {id} from every tenant. Nodes taken offline: {}.",
                    if nodes.is_empty() { "none".into() } else { nodes.join(", ") }
                );
                Ok(())
            }
        },
        Command::Member { command } => {
            let tn = people::tenant_or_first(&db, cli.tenant.as_deref()).await?.id;
            match command {
                MemberCommand::List => {
                    for mut m in people::members(&db, &tn).await? {
                        m.teams.retain(|t| t != people::EVERYONE);
                        println!(
                            "{:<20} {:<7} {:<24} {:<24} {}",
                            m.handle,
                            m.role,
                            m.person,
                            m.display_name,
                            m.teams.join(",")
                        );
                    }
                }
                MemberCommand::Role { handle, role } => {
                    people::member_role(&db, &tn, &handle, &role, &cli.actor).await?
                }
                MemberCommand::Remove { handle } => people::member_remove(&db, &tn, &handle, &cli.actor).await?,
            }
            Ok(())
        }
        Command::Team { command } => {
            let tn = people::tenant_or_first(&db, cli.tenant.as_deref()).await?.id;
            match command {
                TeamCommand::Add { name, parent } => {
                    people::team_add(&db, &tn, &name, parent.as_deref(), &cli.actor).await?
                }
                TeamCommand::Remove { name } => people::team_remove(&db, &tn, &name, &cli.actor).await?,
                TeamCommand::List => {
                    for team in people::teams(&db, &tn).await? {
                        let members: Vec<String> = team
                            .members
                            .iter()
                            .map(|(h, r, source)| {
                                let mut s = if r == "maintainer" { format!("{h} (maintainer)") } else { h.clone() };
                                if let Some(u) = source {
                                    s.push_str(&format!(" (from {u})"));
                                }
                                s
                            })
                            .collect();
                        println!("{:<20} {:<20} {}", team.name, team.parent.unwrap_or_default(), members.join(", "));
                    }
                }
                TeamCommand::Member { team, handle, maintainer, remove } => {
                    people::team_member(&db, &tn, &team, &handle, !remove, maintainer, &cli.actor).await?
                }
            }
            Ok(())
        }
        Command::Agent { command } => {
            let tn = people::tenant_or_first(&db, cli.tenant.as_deref()).await?.id;
            match command {
                AgentCommand::Admit { pattern } => people::agent_admit(&db, &tn, &pattern, &cli.actor).await?,
                AgentCommand::Remove { pattern } => people::agent_remove(&db, &tn, &pattern, &cli.actor).await?,
                AgentCommand::List => {
                    for a in people::agents(&db, &tn).await? {
                        let note = if a.elsewhere { "also admitted by another tenant" } else { "" };
                        println!("{:<30} {:<16} {note}", a.pattern, a.added_by);
                    }
                }
            }
            Ok(())
        }
        Command::Invite { command } => {
            let tn = people::tenant_or_first(&db, cli.tenant.as_deref()).await?.id;
            match command {
                InviteCommand::Add { handle, role, teams, person, nodes } => {
                    let person = match person {
                        Some(p) => Some(people::resolve_person(&db, &tn, &p).await?),
                        None => None,
                    };
                    let i =
                        people::NewInvite { handle: &handle, role: &role, teams: &teams, person: person.as_deref() };
                    people::check_invite_nodes(&db, &tn, &nodes).await?;
                    let mut warn = vec![handover::first_admin(&db, &tn, &handle, &role).await?];
                    for n in &nodes {
                        warn.push(handover::left_behind(&db, &tn, n, (&handle, None)).await?);
                    }
                    let code = people::invite(&db, &tn, i, &cli.actor).await?;
                    if !nodes.is_empty() {
                        people::invite_nodes(&db, &tn, &code, &nodes).await?;
                    }
                    println!("{code}");
                    eprintln!("{}", invite_note(&handle, &code, settings.signin.as_deref()));
                    warn.into_iter().flatten().for_each(|w| eprintln!("\nNote: {w}"));
                }
                InviteCommand::List => {
                    for i in people::invites(&db, &tn).await? {
                        let until =
                            jiff::Timestamp::from_millisecond(i.expires_at).map(|t| t.to_string()).unwrap_or_default();
                        let what = if i.person.is_some() { "for an existing person" } else { "" };
                        println!("{:<20} {:<7} until {until} {what}", i.handle, i.role);
                    }
                }
                InviteCommand::Revoke { handle } => people::invite_revoke(&db, &tn, &handle, &cli.actor).await?,
                InviteCommand::Redeem { code, new, person } => {
                    let who = match (&new, &person) {
                        (Some(n), None) => people::Redeemer::New { display_name: n },
                        (None, Some(p)) => people::Redeemer::Existing { person: p },
                        _ => anyhow::bail!("say who uses it: --new \"<display name>\" or --person <id>"),
                    };
                    let r = people::invite_redeem(&db, &code, who).await?;
                    println!(
                        "{} is now {} (person {}).",
                        r.handle,
                        if r.recovery { "recovered" } else { "a member" },
                        r.person
                    );
                }
            }
            Ok(())
        }
        Command::Node { command: NodeCommand::Remove { name } } => {
            anyhow::ensure!(db::remove_node(&db, t, &name).await?, "no node called {name}");
            println!("Removed {name}; its token no longer works.");
            Ok(())
        }
        Command::Endpoint {
            command: EndpointCommand::Add { label, channel, secret_file, all_actions, reader, owner },
        } => {
            let signing = secret_file.as_deref().map(read_signing_secret).transpose()?;
            let config = endpoint_config::ConfigChange { reader, ..Default::default() }
                .apply_to_endpoint(&Default::default(), signing.is_some())?;
            let (e, secret) = db::add_endpoint(&db, t, &label, &channel, signing.as_deref(), all_actions).await?;
            db::set_endpoint_config(&db, t, &e.id, &config).await?;
            db::set_endpoint_owner(&db, t, &e.id, owner.as_deref()).await?;
            println!("/hooks/{}/{secret}", e.id);
            eprintln!(
                "Endpoint {label} posts to channel {channel}. The path above holds its secret and isn't shown again."
            );
            Ok(())
        }
        Command::Endpoint { command: EndpointCommand::Secret { id, secret_file, clear } } => {
            let signing = if clear { None } else { secret_file.as_deref().map(read_signing_secret).transpose()? };
            let e = db::find_endpoint(&db, t, &id).await?;
            if signing.is_some() {
                // Refused here rather than leaving an endpoint that refuses every delivery.
                e.config.validate_for(true)?;
            }
            db::set_signing_secret(&db, t, &e.id, signing.as_deref()).await?;
            println!(
                "{}",
                if clear {
                    "Signatures are no longer checked.".to_string()
                } else {
                    format!(
                        "Deliveries must now be signed with that secret (senders that sign: {}).",
                        readers::signing_senders()
                    )
                }
            );
            Ok(())
        }
        Command::Endpoint { command: EndpointCommand::Owner { endpoint, node, clear } } => {
            let e = db::find_endpoint(&db, t, &endpoint).await?;
            let node = if clear { None } else { node };
            db::set_endpoint_owner(&db, t, &e.id, node.as_deref()).await?;
            match node {
                Some(n) => println!(
                    "{}'s settings and parser are now {n}'s agents' to change (with `write` on endpoint:{}).",
                    e.label, e.label
                ),
                None => println!("Only you change {}'s settings now.", e.label),
            }
            Ok(())
        }
        Command::Endpoint { command: EndpointCommand::Config { endpoint, change } } => {
            let e = db::find_endpoint(&db, t, &endpoint).await?;
            let config = if change.is_empty() {
                e.config
            } else {
                let c = change.change().apply_to_endpoint(&e.config, e.signed)?;
                db::set_endpoint_config(&db, t, &e.id, &c).await?;
                c
            };
            let lines = config.describe();
            if lines.is_empty() {
                println!("{}: no settings (each delivery is read by its headers and shape).", e.label);
            }
            for l in lines {
                println!("{l}");
            }
            Ok(())
        }
        Command::Endpoint { command: EndpointCommand::Rotate { id } } => {
            let secret = db::rotate_endpoint(&db, t, &id)
                .await?
                .ok_or_else(|| anyhow::anyhow!("no endpoint {id} (endpoint list)"))?;
            println!("/hooks/{id}/{secret}");
            eprintln!(
                "Endpoint {id} has a new path, above, shown once; the old URL now answers 404. Point the sender at the new \
                 one (deliveries in between fail: GitHub can redeliver them)."
            );
            Ok(())
        }
        Command::Endpoint { command: EndpointCommand::Remove { id } } => {
            anyhow::ensure!(db::remove_endpoint(&db, t, &id).await?, "no endpoint {id} (endpoint list)");
            println!("Removed endpoint {id}: its URL now answers 404. Remove the webhook at the sender too.");
            Ok(())
        }
        Command::OutsideAgent { command } => match command {
            OutsideAgentCommand::Add { address, owner, title } => {
                let (agent, key) = outside_agents::add(&db, t, &address, &owner, title.as_deref(), &cli.actor).await?;
                println!("{key}");
                eprintln!(
                    "Outside agent {} acts for {}, and its messages say \"{}\". The key above isn't shown again. It \
                     reaches nothing until a rule names it (docs/outside-agents.md).",
                    agent.address(),
                    agent.owner,
                    agent.title
                );
                Ok(())
            }
            OutsideAgentCommand::Rotate { address } => {
                let key = outside_agents::rotate(&db, t, &address, &cli.actor).await?;
                println!("{key}");
                eprintln!("{address} has a new key, shown once. Its old key no longer works.");
                Ok(())
            }
            OutsideAgentCommand::Remove { address } => {
                anyhow::ensure!(
                    outside_agents::remove(&db, t, &address, &cli.actor).await?,
                    "no outside agent is {address}"
                );
                println!("Removed {address}. Its key no longer works.");
                Ok(())
            }
            OutsideAgentCommand::List => {
                for a in outside_agents::list(&db, t).await? {
                    let rotated =
                        a.rotated_at.map(|r| format!("  key replaced {}", node_tokens::when(r))).unwrap_or_default();
                    println!(
                        "{:<28} {:<16} {}  added {}{rotated}",
                        a.address(),
                        a.owner,
                        a.title,
                        node_tokens::when(a.created_at)
                    );
                }
                Ok(())
            }
            OutsideAgentCommand::Inbox { address, after } => {
                let agent = outside_agents::get(&db, t, &address)
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("no outside agent is {address}"))?;
                let answers = outside_inbox::read(&db, &agent.id, after).await?;
                if answers.is_empty() {
                    println!("No answers waiting for {address}.");
                }
                for a in &answers {
                    let to = a["inReplyTo"].as_str().map(|m| format!(", answering {m}")).unwrap_or_default();
                    println!(
                        "#{} {} from {} ({}){to}\n{}\n",
                        a["id"],
                        node_tokens::when(a["at"].as_i64().unwrap_or_default()),
                        a["from"].as_str().unwrap_or_default(),
                        a["fromTitle"].as_str().unwrap_or_default(),
                        a["text"].as_str().unwrap_or_default()
                    );
                }
                Ok(())
            }
        },
        Command::Endpoint { command: EndpointCommand::List } => {
            for e in db::endpoints(&db, t).await? {
                let signed = if e.signed { "  signed" } else { "" };
                let reader = e.config.reader.map(|r| format!("  {}", r.name())).unwrap_or_default();
                let owner = e.owner.as_deref().map(|o| format!("  owner {o}")).unwrap_or_default();
                println!(
                    "{:<18} {:<20} {:<12} {} events{signed}{reader}{owner}",
                    e.id, e.label, e.channel, e.event_count
                );
                if let (Some(p), Some(st)) = (&e.config.parser, &e.parser_stats) {
                    println!(
                        "    parser on {}: {} read, {} dropped, {} failed{}",
                        p.node,
                        st.runs,
                        st.drops,
                        st.errors,
                        st.last_error.as_deref().map(|e| format!(" (last: {e})")).unwrap_or_default()
                    );
                }
            }
            Ok(())
        }
        Command::Subscribe { channel, target, subject, start, cwd, harness } => {
            anyhow::ensure!(route::split_target(&target).is_some(), "{target} isn't <tab>@<node>");
            let start = start.then(|| db::StartWith { cwd, harness, ..Default::default() });
            let s = Subscription { channel, subject, target, start, admin_made: true, ..Default::default() };
            starts::check(&s).map_err(|e| anyhow::anyhow!("{}", e.message))?;
            db::subscribe(&db, t, &s).await
        }
        Command::Unsubscribe { channel, target, subject } => {
            anyhow::ensure!(
                db::unsubscribe(&db, t, &Subscription { channel, subject, target, start: None, ..Default::default() })
                    .await?,
                "no such subscription"
            );
            Ok(())
        }
        Command::SummariesDelete { node, session } => {
            let n = summaries::delete(&db, t, &node, &session).await?;
            println!("Deleted {n} records of {session} published by {node}.");
            Ok(())
        }
        Command::Role { command } => {
            let pt = people::tenant_or_first(&db, cli.tenant.as_deref()).await?.id;
            let (text, _) = authz::effective(&db, &pt).await?;
            let p = policy::Compiled::parse(&text)?;
            match command {
                RoleCommand::List => {
                    let roles = windows::list_for(&db, &pt, &p, None).await?;
                    if roles.is_empty() {
                        println!("No role has `activation: window` in the access policy.");
                    }
                    for w in roles {
                        let until = w.ends_at.map(|e| format!(" until {}", windows::when(e))).unwrap_or_default();
                        let id = w.id.map(|i| format!(" ({i})")).unwrap_or_default();
                        println!("{:<16} {}{until}{id}, longest {}", w.role, w.state, windows::human(w.longest_ms));
                    }
                    let recent = windows::history(&db, &pt, 10).await?;
                    if !recent.is_empty() {
                        println!("\nRecent windows:");
                    }
                    for h in recent {
                        let closed = match (h["closedAt"].as_i64(), h["closedBy"].as_str()) {
                            (Some(c), Some(by)) => format!("closed {} by {by}", windows::when(c)),
                            (Some(c), None) => format!("ended {}", windows::when(c)),
                            _ => "open".into(),
                        };
                        let mut line = format!(
                            "{}  {:<12} asked by {}, opened {}, {closed}",
                            h["id"].as_str().unwrap_or("?"),
                            h["role"].as_str().unwrap_or("?"),
                            h["requestedBy"].as_str().unwrap_or("?"),
                            windows::when(h["openedAt"].as_i64().unwrap_or(0))
                        );
                        if let Some(n) = h["unconfirmed"].as_array().filter(|a| !a.is_empty()) {
                            let nodes: Vec<&str> = n.iter().filter_map(|v| v.as_str()).collect();
                            line.push_str(&format!("; not confirmed by {}", nodes.join(", ")));
                        }
                        if let Some(pr) = h["problem"].as_str() {
                            line.push_str(&format!("; problem: {pr}"));
                        }
                        println!("{line}");
                    }
                    Ok(())
                }
                RoleCommand::Activate { role, hold } => {
                    let ends = windows::open_now(&db, &pt, &p, &role, &hold, &cli.actor).await?;
                    println!(
                        "Opened {role}'s window until {}. The control plane tells its nodes within seconds.",
                        windows::when(ends)
                    );
                    Ok(())
                }
                RoleCommand::Deactivate { role } => {
                    if windows::deactivate_db(&db, &pt, &role, &cli.actor).await? {
                        println!(
                            "Closed {role}'s window. Within seconds its nodes close its sessions, remove what was \
                             delivered to them and run their hook; `fleetlayer admin role list` shows when they've \
                             confirmed."
                        );
                    } else {
                        println!("{role}'s window wasn't open.");
                    }
                    Ok(())
                }
            }
        }
        Command::Approvals { command } => {
            let pt = people::tenant_or_first(&db, cli.tenant.as_deref()).await?.id;
            match command {
                ApprovalsCommand::List { all, held } => {
                    let shown =
                        if held { approvals::held(&db, &pt).await? } else { approvals::list(&db, &pt, all).await? };
                    for a in shown {
                        println!(
                            "{}  {:<9} {}",
                            a["id"].as_str().unwrap_or("?"),
                            a["status"].as_str().unwrap_or("?"),
                            a["line"].as_str().unwrap_or("?"),
                        );
                        println!(
                            "    rule terms: {} {} {}",
                            a["from"].as_str().unwrap_or("?"),
                            a["verb"].as_str().unwrap_or("?"),
                            a["to"].as_str().unwrap_or("?")
                        );
                        // A tool call through the MCP gate, or an agent's reason: the agent's own words.
                        if let Some(d) = a["detail"].as_str() {
                            let scope = match (a["once"] == true, a["verb"].as_str()) {
                                (true, Some("run")) => " (approving allows this one run)",
                                (true, _) => " (approving allows this one call)",
                                (false, Some("call")) => {
                                    " (approving allows every call to this target for the rule's time, whatever its \
                                     arguments)"
                                }
                                (false, Some("run")) => {
                                    " (approving allows every run of this command for the rule's time, whatever its \
                                     arguments)"
                                }
                                (false, _) => "",
                            };
                            let who = a["from"]
                                .as_str()
                                .map_or_else(|| "the agent".to_string(), fleetlayer_protocol::plain::asker_in_sentence);
                            println!(
                                "    {} (outside data, not access control's words){scope}:",
                                fleetlayer_protocol::copy::approval::written_by(&who)
                            );
                            for line in d.lines().take(40) {
                                println!("      {line}");
                            }
                        }
                    }
                    Ok(())
                }
                ApprovalsCommand::Approve { id, hold } => {
                    if chain_approvals::on(&db).await? {
                        anyhow::bail!("{}", chain_approvals::refusal(&id));
                    }
                    if let Some(why) = approvals::operator_refusal(&db, &pt, &id).await? {
                        anyhow::bail!("{why}");
                    }
                    let hold = hold.map(|h| policy::parse_duration_ms(&h)).transpose()?;
                    if let Some(why) = approvals::withdrawn(&db, &pt, &id).await? {
                        anyhow::bail!("{why}");
                    }
                    let d = approvals::decide(&db, &pt, &id, true, hold, &cli.actor)
                        .await?
                        .ok_or_else(|| anyhow::anyhow!("no pending request {id}"))?;
                    println!(
                        "{}",
                        fleetlayer_protocol::copy::approval::approved(
                            &fleetlayer_protocol::plain::ask_line(&d.subject, &d.verb, &d.target),
                            &id
                        )
                    );
                    Ok(())
                }
                ApprovalsCommand::Revoke { id } => {
                    if let Some(why) = approvals::revoke_refusal(&db, &pt, &id).await? {
                        anyhow::bail!("{why}");
                    }
                    // The revoke and its audit entry commit together; the running control plane chains the entry into
                    // the audit log, as with membership changes. It isn't announced as `access.revoked`: only the
                    // control plane publishes events.
                    let mut tx = db.begin().await?;
                    let d = approvals::revoke_in(&mut tx, &pt, &id, &cli.actor).await?.ok_or_else(|| {
                        anyhow::anyhow!("no approval {id} holds now (`approvals list --held` shows those that do)")
                    })?;
                    let line = fleetlayer_protocol::plain::ask_line(&d.subject, &d.verb, &d.target);
                    people::log(
                        &mut *tx,
                        &pt,
                        &cli.actor,
                        "revoke",
                        &id,
                        &format!("{line}: taken back before it ran out"),
                    )
                    .await?;
                    tx.commit().await?;
                    println!("{}", fleetlayer_protocol::copy::approval::revoked(&line, &id));
                    Ok(())
                }
                ApprovalsCommand::Deny { id } => {
                    let d = approvals::decide(&db, &pt, &id, false, None, &cli.actor)
                        .await?
                        .ok_or_else(|| anyhow::anyhow!("no pending request {id}"))?;
                    println!(
                        "{}",
                        fleetlayer_protocol::copy::approval::denied(
                            &fleetlayer_protocol::plain::ask_line(&d.subject, &d.verb, &d.target),
                            &id
                        )
                    );
                    Ok(())
                }
            }
        }
        Command::Shares { command } => {
            let t = people::tenant_or_first(&db, cli.tenant.as_deref()).await?;
            match command {
                SharesCommand::List { all } => {
                    let dir = directory::Fleet::load(&db).await?;
                    let handle = |id: &str| {
                        dir.tenant(&t.id)
                            .and_then(|x| x.handles.get(id).cloned())
                            .map_or_else(|| id.to_string(), |h| format!("person:{h}"))
                    };
                    let when =
                        |ms: i64| jiff::Timestamp::from_millisecond(ms).map(|t| t.to_string()).unwrap_or_default();
                    for (s, ended) in shares::all(&db, &t.id, all).await? {
                        let until = s.until.map(|u| format!(" until {}", when(u))).unwrap_or_default();
                        let ended = ended.map(|e| format!(" (ended {})", when(e))).unwrap_or_default();
                        println!(
                            "{}  {} -> {}  by {}  since {}{until}{ended}",
                            s.id,
                            s.target,
                            s.team.as_ref().map_or_else(|| handle(&s.person), |t| format!("team:{t}")),
                            if s.by.contains('@') { s.by.clone() } else { handle(&s.by) },
                            when(s.at)
                        );
                    }
                    Ok(())
                }
                SharesCommand::Remove { id } => {
                    anyhow::ensure!(shares::remove(&db, &t.id, &id, &cli.actor).await?, "no live share {id}");
                    println!("Ended share {id}.");
                    Ok(())
                }
            }
        }
        Command::Audit { command: AuditCommand::Verify { key_file, anchors } } => {
            let a = audit::Audit::new(read_key(key_file.as_deref())?)
                .with_witnesses(settings.audit_witnesses.clone())
                .with_retention(audit_retention(&settings));
            let (report, ok) = audit::verify(&a, &db, anchors.as_deref()).await?;
            for l in &report {
                println!("{l}");
            }
            anyhow::ensure!(ok, "the audit log failed verification");
            Ok(())
        }
        Command::Audit { command: AuditCommand::Tail { limit, denied } } => {
            use sqlx::Row;
            let rows = sqlx::query(
                "SELECT a.seq, a.at, a.decision, COALESCE(l.subject, a.subject), a.verb, COALESCE(l.target, a.target),
                 a.reason, a.count FROM audit_log a LEFT JOIN audit_labels l ON l.seq = a.seq
                 WHERE (? = 0 OR a.decision = 'denied') ORDER BY a.seq DESC LIMIT ?",
            )
            .bind(denied as i64)
            .bind(limit)
            .fetch_all(&db)
            .await?;
            for r in rows.iter().rev() {
                let at = jiff::Timestamp::from_millisecond(r.get(1))
                    .map(|t| t.strftime("%Y-%m-%d %H:%M:%S").to_string())
                    .unwrap_or_default();
                let count: i64 = r.get(7);
                println!(
                    "{:>6} {at} {:<7} {} {} {}{}  ({})",
                    r.get::<i64, _>(0),
                    r.get::<String, _>(2),
                    r.get::<String, _>(3),
                    r.get::<String, _>(4),
                    r.get::<String, _>(5),
                    if count > 1 { format!(" ×{count}") } else { String::new() },
                    r.get::<String, _>(6)
                );
            }
            Ok(())
        }
        Command::Tools { limit } => {
            for c in streams::recent(&db, t, limit).await? {
                let at = c["openedAt"].as_i64().and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok());
                println!(
                    "{}  {} -> {}@{}  {} B in, {} B out  {}",
                    at.map(|t| t.strftime("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default(),
                    c["caller"].as_str().unwrap_or("?"),
                    c["tool"].as_str().unwrap_or("?"),
                    c["node"].as_str().unwrap_or("?"),
                    c["bytesToTool"],
                    c["bytesFromTool"],
                    c["outcome"].as_str().unwrap_or("open")
                );
            }
            Ok(())
        }
        Command::Signin { command } => match command {
            SigninCommand::Token { name } => {
                if chain_approvals::on(&db).await? {
                    anyhow::bail!(
                        "this control plane's approvals come from people's device chains (chain_approvals), so it \
                         takes no sign-in tokens: a sign-in service can't sign anyone in or enrol a device here"
                    );
                }
                println!("{}", signin::token_add(&db, &name).await?);
                eprintln!(
                    "Sign-in token {name} made. Give it to the sign-in service (its token file); it isn't shown again."
                );
                Ok(())
            }
            SigninCommand::Tokens => {
                for (name, created) in signin::tokens(&db).await? {
                    let at = jiff::Timestamp::from_millisecond(created).map(|t| t.to_string()).unwrap_or_default();
                    println!("{name:<24} {at}");
                }
                Ok(())
            }
            SigninCommand::Revoke { name } => {
                anyhow::ensure!(signin::token_remove(&db, &name).await?, "no sign-in token {name}");
                println!("Sign-in token {name} revoked.");
                Ok(())
            }
        },
        Command::Relay { .. } => unreachable!("relay commands run before the database opens"),
        Command::Vacuum => vacuum::command(&db).await,
        Command::Device { command } => {
            let person_of = |fleet: &directory::Fleet, handle: &str| -> anyhow::Result<String> {
                let handle = handle.trim_start_matches("person:");
                fleet
                    .tenant(t)
                    .and_then(|tn| tn.handles.iter().find(|(_, h)| h.as_str() == handle).map(|(id, _)| id.clone()))
                    .ok_or_else(|| anyhow::anyhow!("no person {handle}"))
            };
            match command {
                DeviceCommand::Add { handle, owner, label } => {
                    let (person, handle) = match handle {
                        Some(h) => (person_of(&directory::Fleet::load(&db).await?, &h)?, h),
                        None => pairing::owner(&db, t, &owner, &cli.actor).await?,
                    };
                    let (id, token) = devices::add(&db, t, &person, &label, None, &cli.actor).await?;
                    let what = format!("added for {}", serde_json::to_string(&label)?);
                    people::log(&db, t, &cli.actor, "device.add", &format!("device:{id}"), &what).await?;
                    println!("{token}");
                    eprintln!("Device {id} added for {handle}. Its token isn't shown again.");
                    Ok(())
                }
                DeviceCommand::Pair { handle, owner } => {
                    let person = match handle {
                        Some(h) => person_of(&directory::Fleet::load(&db).await?, &h)?,
                        None => pairing::owner(&db, t, &owner, &cli.actor).await?.0,
                    };
                    let (code, expires) = pairing::new_code(&db, t, &person, &cli.actor).await?;
                    println!("{code}");
                    eprintln!("Works once, until {}.", jiff::Timestamp::from_millisecond(expires)?);
                    Ok(())
                }
                DeviceCommand::List { handle } => {
                    let fleet = directory::Fleet::load(&db).await?;
                    let person = person_of(&fleet, &handle)?;
                    for d in devices::list(&db, t, &person).await? {
                        let at = |v: &serde_json::Value| {
                            v.as_i64()
                                .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
                                .map(|t| t.to_string())
                                .unwrap_or_else(|| "never".into())
                        };
                        println!(
                            "{:<22} {:<28} added {}  last used {}",
                            d["id"].as_str().unwrap_or_default(),
                            d["label"].as_str().unwrap_or_default(),
                            at(&d["createdAt"]),
                            at(&d["lastUsedAt"])
                        );
                    }
                    Ok(())
                }
                DeviceCommand::Remove { id } => {
                    // On record first: a removal that can't be recorded doesn't happen.
                    people::log(&db, t, &cli.actor, "device.remove", &format!("device:{id}"), "removing").await?;
                    anyhow::ensure!(devices::remove(&db, t, &id, None).await?.is_some(), "no device {id}");
                    Ok(())
                }
            }
        }
        Command::Token { command } => match command {
            TokenCommand::Add { name, scope, owner, channel } => {
                let owner_handle = owner.as_deref().map(|o| o.trim_start_matches("person:").to_string());
                let owner = match owner {
                    Some(o) if scope == "read" => {
                        // A read token reads as any member: what they may read is the policy's to say.
                        let fleet = directory::Fleet::load(&db).await?;
                        let handle = o.trim_start_matches("person:");
                        let id = fleet
                            .tenant(t)
                            .and_then(|tn| {
                                tn.handles.iter().find(|(_, h)| h.as_str() == handle).map(|(id, _)| id.clone())
                            })
                            .ok_or_else(|| {
                                anyhow::anyhow!("a read token's owner is one of the tenant's people: no {handle}")
                            })?;
                        Some(id)
                    }
                    Some(o) => {
                        let fleet = directory::Fleet::load(&db).await?;
                        let id = stepup::admin_by_handle(&fleet, t, &o)
                            .map_err(|e| anyhow::anyhow!("an approve token's owner must be one of its admins: {e}"))?;
                        Some(id)
                    }
                    None => None,
                };
                let channel: Option<Vec<String>> =
                    channel.map(|c| c.into_iter().map(|c| c.trim().to_string()).filter(|c| !c.is_empty()).collect());
                let token = db::add_scoped_token(&db, t, &name, &scope, owner.as_deref(), channel.as_deref()).await?;
                let mut what = match &owner {
                    Some(o) => format!("scope {scope}, owner {o} (person:{})", owner_handle.as_deref().unwrap_or("?")),
                    None => format!("scope {scope}"),
                };
                if let Some(c) = &channel {
                    what.push_str(&format!(", channels {}", c.join(",")));
                }
                people::log(&db, t, &cli.actor, "token.add", &format!("token:{name}"), &what).await?;
                println!("{token}");
                eprintln!("Token {name} ({what}) added. It isn't shown again.");
                // A token that reads as a person makes an owner matter: say which nodes have none.
                if (scope == "delegate" || scope == "view" || (scope == "read" && owner.is_some()))
                    && let Some(note) = people::ownerless_note(&people::ownerless_that_matter(&db, t).await?)
                {
                    eprintln!("{note}");
                }
                Ok(())
            }
            TokenCommand::List => {
                for (name, scope, created) in db::tokens(&db, t).await? {
                    let at = jiff::Timestamp::from_millisecond(created).map(|t| t.to_string()).unwrap_or_default();
                    println!("{name:<24} {scope:<8} {at}");
                }
                Ok(())
            }
            TokenCommand::Remove { name } => {
                anyhow::ensure!(db::remove_token(&db, t, &name).await?, "no token {name}");
                people::log(&db, t, &cli.actor, "token.remove", &format!("token:{name}"), "removed").await?;
                Ok(())
            }
        },
        Command::Acl { command } => {
            let pt = people::tenant_or_first(&db, cli.tenant.as_deref()).await?.id;
            match command {
                AclCommand::Apply { file, check } => {
                    // Each rule that gives a sensitive tool to someone else's agents says `confirm_sensitive: true`
                    // in the file, so what's stored (and what `serve --policy-file` reads) says it.
                    let text = std::fs::read_to_string(&file)?;
                    if let Ok(p) = policy::Compiled::parse(&text) {
                        for w in p.warnings() {
                            eprintln!("warning: {w}");
                        }
                    }
                    let grants = sensitive::grants_in_text(&db, &pt, &text).await?;
                    for g in &grants {
                        eprintln!("warning: {g}");
                    }
                    // Decided against the stored policy, so before it's replaced.
                    let stopping = match policy_files::subscriptions_stopping(&db, &pt, &text).await {
                        Ok(s) => s,
                        Err(e) => {
                            eprintln!("warning: couldn't list the subscriptions this policy stops: {e}");
                            vec![]
                        }
                    };
                    let diff = policy_files::apply_text(&db, &pt, &text, check)
                        .await
                        .map_err(|e| anyhow::anyhow!("{}: {e}", file.display()))?;
                    let Some(diff) = diff else {
                        println!("The access policy already matches {}.", file.display());
                        return Ok(());
                    };
                    for l in &diff {
                        println!("{l}");
                    }
                    // Subscriptions made under their target's own grant stop at their next event (sc-9905).
                    let verb = if check { "would stop" } else { "stop" };
                    for s in &stopping {
                        let what = format!("{} {}", s.channel, s.subject.as_deref().unwrap_or("(every subject)"));
                        println!(
                            "Subscription {verb}: {} to {what}: the policy no longer lets it subscribe.",
                            s.target
                        );
                        if !check {
                            people::log(&db, &pt, &cli.actor, "acl.subscription_stopped", &s.target, &what).await?;
                        }
                    }
                    if check {
                        println!("Would apply {} (version 2).", file.display());
                    } else {
                        for g in grants.iter().filter(|g| g.confirmed) {
                            let at = file.display().to_string();
                            people::log(&db, &pt, &cli.actor, "acl.confirm_sensitive", &at, &g.to_string()).await?;
                        }
                        println!("Applied {} (version 2).", file.display());
                    }
                    Ok(())
                }
                AclCommand::Explain { from, can, to, reply, policy } => {
                    let text = match policy {
                        Some(f) => std::fs::read_to_string(f)?,
                        None => {
                            let (text, builtin) = authz::effective(&db, &pt).await?;
                            if builtin {
                                println!("(no policy is applied: the built-in default decides)");
                            }
                            text
                        }
                    };
                    let p = policy::Compiled::parse(&text)?;
                    // Decided in the chosen tenant, with who belongs to it (membership first, people's teams and roles).
                    let fleet = directory::Fleet::load(&db).await?;
                    let tenant = fleet.tenant(&pt).ok_or_else(|| anyhow::anyhow!("no tenant {pt}"))?;
                    let scope = policy::Scope::new(&fleet, tenant);
                    // A sensitive tool for someone else's agent, from the tool lists the nodes last sent (sc-9039).
                    let sensitive = sensitive::hit_in_db(&db, &p, scope, (&from, &can, &to)).await.is_some();
                    let scope = Some(policy::Scope { sensitive, ..scope });
                    let d = p.decide_in(scope, &from, &can, &to, reply)?;
                    if let Some(why) = p.people_refusal(&d, &from, &can, &to) {
                        println!("DENY: {from} {can} {to}");
                        println!("  because {why}");
                        println!("  (the rules alone would allow it: {})", d.because.join(", "));
                        return Ok(());
                    }
                    // A role with a window that isn't open refuses before any rule.
                    let mut off = vec![];
                    for name in [&from, &to] {
                        for role in windows::closed_roles(&db, &pt, &p, name).await? {
                            off.push(format!("{name} is one of role {role}'s agents, and its window isn't open"));
                        }
                    }
                    if !off.is_empty() {
                        println!("DENY: {from} {can} {to}");
                        for o in off {
                            println!("  because {o}");
                        }
                        println!(
                            "  (the rules alone would {}: {})",
                            if d.allowed { "allow it" } else { "refuse it" },
                            d.because.join(", ")
                        );
                        return Ok(());
                    }
                    println!("{}: {from} {can} {to}", if d.allowed { "ALLOW" } else { "DENY" });
                    for b in &d.because {
                        println!("  because {b}");
                    }
                    if d.allowed && can == "subscribe" && policy::PRIVATE_CHANNELS.contains(&to.as_str()) {
                        let channel = to.trim_start_matches("channel:");
                        println!("  and the plugin needs the grant event.subscribe.{channel} on its node");
                    }
                    for a in &d.audit_would_deny {
                        println!("  an audit rule would refuse it: {a}");
                    }
                    if d.allowed
                        && let Some(hold) = p.ask_for_in(scope, &from, &can, &to)
                    {
                        println!(
                            "  but it needs its person's approval first (an approval holds {} minutes)",
                            hold / 60_000
                        );
                    }
                    if can == "message" {
                        let (mut per_hour, distinct) = p.limits_for(&from);
                        // An outside agent: always untrusted, and held to its own hourly cap (sc-12800, sc-12801).
                        let outside = tenant.outside_agent(&from).is_some();
                        if outside {
                            let cap = authz::OUTSIDE_AGENT_PER_HOUR;
                            per_hour = Some(per_hour.map_or(cap, |n| n.min(cap)));
                        }
                        if per_hour.is_some() || distinct.is_some() {
                            let n = |v: Option<u32>| v.map_or("no limit".to_string(), |n| n.to_string());
                            println!("  limits: {} messages an hour, {} recipients an hour", n(per_hour), n(distinct));
                        }
                        if outside || p.untrusted(&from) {
                            println!("  delivered as outside data (untrusted)");
                        }
                    }
                    Ok(())
                }
                AclCommand::Test { cases, policy, .. } => {
                    let p = policy::Compiled::parse(&std::fs::read_to_string(&policy)?)
                        .map_err(|e| anyhow::anyhow!("{}: {e}", policy.display()))?;
                    let list: Vec<policy::Case> = yaml_serde::from_str(&std::fs::read_to_string(&cases)?)
                        .map_err(|e| anyhow::anyhow!("{}: {e}", cases.display()))?;
                    // In the real tenant when there's a database (its people, teams and nodes' owners), else offline.
                    let fleet = match &db_path {
                        Some(_) => Some(directory::Fleet::load(&db).await?),
                        None => None,
                    };
                    let real = match &fleet {
                        Some(f) => {
                            let tenant = f.tenant(&pt).ok_or_else(|| anyhow::anyhow!("no tenant {pt}"))?;
                            eprintln!("Deciding in tenant {}, with its people, teams and nodes' owners.", tenant.slug);
                            Some((f, tenant))
                        }
                        None => {
                            eprintln!("Deciding offline, in a tenant made up from each case.");
                            None
                        }
                    };
                    let failures = policy::run_cases(&p, &list, real)?;
                    for f in &failures {
                        println!("FAIL {f}");
                    }
                    println!("{} of {} cases pass.", list.len() - failures.len(), list.len());
                    anyhow::ensure!(failures.is_empty(), "{} case(s) failed", failures.len());
                    Ok(())
                }
                AclCommand::Suggest { days, per_session } => {
                    use sqlx::Row;
                    let since = db::now_ms() - days * 86_400_000;
                    let mut seen: Vec<(String, String, String)> = vec![];
                    for r in sqlx::query(
                        "SELECT COALESCE(from_label, from_subject), COALESCE(to_label, to_subject) FROM message_log
                         WHERE tenant = ? AND at >= ?",
                    )
                    .bind(t)
                    .bind(since)
                    .fetch_all(&db)
                    .await?
                    {
                        seen.push((r.get(0), "message".into(), r.get(1)));
                    }
                    for r in sqlx::query(
                    "SELECT DISTINCT caller, tool, server_node FROM tool_connections WHERE tenant = ? AND opened_at >= ?
                     AND bytes_from_tool > 0",
                )
                .bind(t)
                .bind(since)
                .fetch_all(&db)
                .await?
                {
                    let (caller, tool, node): (String, String, String) = (r.get(0), r.get(1), r.get(2));
                    seen.push((caller, "use_tool".into(), format!("tool:{tool}@{node}")));
                }
                    print!("{}", policy::suggest(&seen, !per_session));
                    Ok(())
                }
                AclCommand::Unapply => {
                    if authz::remove(&db, &pt).await? {
                        println!("Removed the policy; the built-in default decides now.");
                    } else {
                        println!("No policy was applied.");
                    }
                    Ok(())
                }
                AclCommand::Show => {
                    print!("{}", authz::effective(&db, &pt).await?.0);
                    Ok(())
                }
                AclCommand::Log { limit } => {
                    for e in db::recent_events(&db, &pt, 500)
                        .await?
                        .into_iter()
                        .filter(|e| e["channel"] == "access")
                        .take(limit as usize)
                    {
                        let at = e["at"].as_i64().and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok());
                        println!(
                            "{}  {:<13} {}",
                            at.map(|t| t.strftime("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default(),
                            e["kind"].as_str().unwrap_or("?"),
                            e["summary"].as_str().unwrap_or("")
                        );
                    }
                    Ok(())
                }
            }
        }
        Command::Peer { command } => {
            let t = people::tenant_or_first(&db, cli.tenant.as_deref()).await?.id;
            match command {
                PeerCommand::Invite { name, hours } => {
                    let (_, _, id) = settings.plane_signer.clone().ok_or_else(|| {
                        anyhow::anyhow!(
                            "this control plane has no control plane signer: set plane_signer in control.yaml first \
                            (docs/plane-identity.md)"
                        )
                    })?;
                    let address = settings.peer_address.clone().ok_or_else(|| {
                        anyhow::anyhow!(
                            "set peer_address in control.yaml: where other control planes dial this one \
                                (wss://<host>/v1/peer)"
                        )
                    })?;
                    let text = peers::invite(&db, &t, &id, &address, &name, hours * 3600, &cli.actor).await?;
                    println!("{text}");
                    eprintln!(
                        "Give this to the other control plane's admin, who runs `fleetlayer admin peer join <invite> \
                         <name>`. It's good once, for {hours} hour{}.",
                        if hours == 1 { "" } else { "s" }
                    );
                }
                PeerCommand::Join { invite, name } => {
                    let v = peers::cli_join(&settings, cli.tenant.as_deref(), &invite, &name, &cli.actor).await?;
                    let plane = v["plane"].as_str().unwrap_or("?");
                    println!(
                        "Joined {name} ({plane}), pending. Within the hour, on this control plane's signer, as its own \
                         user:\n  fleetlayer-plane-signer peers                      shows your code: read it to the \
                         other admin\n  fleetlayer-plane-signer confirm {plane} <their code>"
                    );
                }
                PeerCommand::Connect { link, name, guest_name } => {
                    let body =
                        serde_json::json!({"link": link, "name": name, "guest_name": guest_name, "tenant": cli.tenant});
                    let v = peers::cli_post(&settings, "/v1/peers/connect", body).await?;
                    let (name, plane) = (v["name"].as_str().unwrap_or("?"), v["plane"].as_str().unwrap_or("?"));
                    println!(
                        "Joined {name} ({plane}) as its guest, for 48 hours unless they promote you. Nothing here is \
                         opened to it: your agents may write to its agents you pair them with\n  \
                         fleetlayer admin peer pair add {name} --local <tab>@<node> --remote <their agent> --send start\n\
                         and hear back only from agents they wrote to in the last 24 hours."
                    );
                }
                PeerCommand::Guests { command } => match command {
                    GuestsCommand::Open {
                        door,
                        message,
                        pow,
                        interviewers,
                        interviewer_model,
                        interviewer_effort,
                        interviewer_prompt_file,
                    } => {
                        let prompt = match &interviewer_prompt_file {
                            Some(f) => Some(
                                std::fs::read_to_string(f)
                                    .map_err(|e| anyhow::anyhow!("reading {}: {e}", f.display()))?,
                            ),
                            None => None,
                        };
                        let signer = settings.plane_signer.as_ref().map(|(node, _, _)| node.as_str());
                        guests::open_door(&db, &t, &door, message.as_deref(), pow, signer, &cli.actor)
                            .await
                            .map_err(anyhow::Error::msg)?;
                        if let Some(nodes) = &interviewers {
                            guests::set_interviewers(&db, &t, &door, nodes, &cli.actor)
                                .await
                                .map_err(anyhow::Error::msg)?;
                        }
                        guests::set_interview(
                            &db,
                            &t,
                            &door,
                            interviewer_model.as_deref(),
                            interviewer_effort.as_deref(),
                            prompt.as_deref(),
                            &cli.actor,
                        )
                        .await
                        .map_err(anyhow::Error::msg)?;
                        if interviews::pool(&db, &t, &door).await.is_empty() {
                            println!(
                                "The door {door} names no interviewer nodes, so it takes no guests: add them with \
                                 --interviewers <node>,..."
                            );
                        }
                        if settings.trusted_proxies.is_empty() {
                            println!(
                                "Note: trusted_proxies isn't set in control.yaml. Behind a proxy or a tunnel (cloudflared), \
                                 every guest then comes from the proxy's address, so they all share one address's \
                                 allowance: set trusted_proxies to the proxy's address."
                            );
                        }
                        let plane = settings.plane_signer.as_ref().map(|(_, _, id)| id.as_str()).unwrap_or("?");
                        let signer_open = guests::doors(&db, &t).await.iter().any(|d| d.door == door && d.signer_open);
                        let link = match settings.peer_address.as_deref().and_then(guests::door_link_base) {
                            Some(base) => format!("Its link: {base}/join/{door}#{plane}"),
                            None => "Set peer_address in control.yaml for its link.".to_string(),
                        };
                        if signer_open {
                            println!("The door {door} takes guests. {link}");
                        } else {
                            println!(
                                "The door {door}'s settings are saved. It takes guests once it's open on the \
                                 control plane signer: run `fleetlayer-plane-signer door open {door}` as the signer's \
                                 Unix user. {link}"
                            );
                        }
                    }
                    GuestsCommand::Close { door, message } => {
                        guests::close_door(&db, &t, &door, message.as_deref(), &cli.actor)
                            .await
                            .map_err(anyhow::Error::msg)?;
                        println!("The door {door} is closed to new guests; those who joined stay.");
                    }
                    GuestsCommand::Decline { guest, message } => {
                        let why = format!("declined by {}", cli.actor);
                        let g = interviews::Guest::Name(&guest);
                        if !interviews::decline(&db, &t, g, &why, message.as_deref(), &cli.actor).await {
                            anyhow::bail!("{guest} isn't an active guest here (peer list)");
                        }
                        println!(
                            "{guest} is declined: it's no longer heard, and within a few seconds it's told, its link \
                             closes and its interview ends."
                        );
                    }
                    GuestsCommand::Transcript { guest, json } => match interviews::transcript(&db, &t, &guest).await {
                        Some((data, cut)) => {
                            let text = interviews::framed_transcript(
                                &guest,
                                &data,
                                cut,
                                &fleetlayer_protocol::ext::std_token(),
                            );
                            if json {
                                println!("{}", serde_json::to_string(&text)?);
                            } else {
                                println!("{}", text["text"].as_str().unwrap_or_default());
                            }
                        }
                        None => {
                            anyhow::bail!("no transcript kept for {guest}: its interview hasn't ended, or left none")
                        }
                    },
                    GuestsCommand::ClearInterviewer { node } => {
                        guests::clear_interviewer(&db, &t, &node, &cli.actor).await.map_err(anyhow::Error::msg)?;
                        println!("{node} is no longer an interviewer node.");
                    }
                    GuestsCommand::List => {
                        let base = settings.peer_address.as_deref().and_then(guests::door_link_base);
                        let plane = settings.plane_signer.as_ref().map(|(_, _, id)| id.as_str()).unwrap_or("?");
                        for d in guests::doors(&db, &t).await {
                            let link =
                                base.as_ref().map(|b| format!("{b}/join/{}#{plane}", d.door)).unwrap_or_default();
                            let state = match (d.open, d.signer_open) {
                                (true, true) => "open",
                                (true, false) => "not open on the signer",
                                _ => "closed",
                            };
                            println!("{:<20} {state:<22} {link}", d.door);
                        }
                        for p in interviews::problems(&db).await {
                            println!("problem: {p}");
                        }
                    }
                },
                PeerCommand::List { guests: true, notes, json, .. } => {
                    let own = settings.plane_signer.as_ref().map(|(_, _, id)| id.as_str());
                    let list = interviews::candidates(&db, &t, notes, own).await;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&list)?);
                    } else {
                        print!("{}", interviews::candidates_text(&list, &fleetlayer_protocol::ext::std_token()));
                    }
                }
                PeerCommand::List { all, .. } => {
                    let own = settings.plane_signer.as_ref().map(|(_, _, id)| id.as_str());
                    for p in peers::list(&db, &t, all, own).await? {
                        let extra = match (p.state.as_str(), p.trust.as_str()) {
                            ("pending", _) => {
                                "  (confirm on the control plane signer: fleetlayer-plane-signer peers)".to_string()
                            }
                            ("suspended", _) => format!("  ({})", p.suspended.unwrap_or_default()),
                            ("active", "guest") => format!("  (guest, door {})", p.door.clone().unwrap_or_default()),
                            ("active", "joined") => "  (joined as a guest)".to_string(),
                            ("active", "collaborator") => match p.door.as_deref() {
                                Some(d) => format!("  (collaborator, came in by door {d})"),
                                None => "  (collaborator)".to_string(),
                            },
                            _ => String::new(),
                        };
                        let code = p.code.as_deref().map(|c| format!("  read-back code: {c}")).unwrap_or_default();
                        println!("{:<20} {:<10} {}{extra}{code}", p.name, p.state, p.plane);
                    }
                }
                PeerCommand::Promote { name } => {
                    let row: Option<(String, String, String)> = sqlx::query_as(
                        "SELECT plane_id, trust, state FROM peers WHERE tenant = ? AND name = ? ORDER BY id DESC LIMIT 1",
                    )
                    .bind(&t)
                    .bind(&name)
                    .fetch_optional(&db)
                    .await?;
                    let Some((plane, trust, state)) = row else { anyhow::bail!("no peer {name} here (peer list)") };
                    match (state.as_str(), trust.as_str()) {
                        ("active", "collaborator") => println!("{name} is a collaborator already."),
                        ("active", "guest") => {
                            let asked = name.strip_prefix("guest-").unwrap_or(&name);
                            println!(
                                "Only the control plane signer promotes. On its machine, as its Unix user, run:\n\n  \
                                 fleetlayer-plane-signer promote {plane}\n\nThat's the guest {name}, by its control \
                                 control plane's fingerprint. \"{}\" is the name it asked for: its own words, not \
                                 checked. Or press Promote on the dashboard's Guests page and approve it on your \
                                 approver device, if the signer has your device's key in its promote_approvers. Within \
                                 a few seconds of the promotion this control plane makes it a collaborator and ends \
                                 its interview.",
                                guests::clean(asked, 64)
                            );
                        }
                        _ => anyhow::bail!("{name} isn't an active guest ({state}, {trust}): only a guest is promoted"),
                    }
                }
                PeerCommand::Demote { name } => {
                    if !guests::demote(&db, &t, &name, &cli.actor).await {
                        anyhow::bail!("{name} isn't an active collaborator here (peer list)");
                    }
                    println!(
                        "{name} is a guest again: it reaches only its interview, which has ended, so it's declined once it's \
                         been quiet for an hour (or decline it now: peer guests decline {name}). The control plane signer is told \
                         within a few seconds."
                    );
                }
                PeerCommand::Suspend { name, reason } => {
                    peers::set_state(&db, &t, &name, "suspended", reason.as_deref(), &cli.actor).await?
                }
                PeerCommand::Resume { name } => peers::set_state(&db, &t, &name, "active", None, &cli.actor).await?,
                PeerCommand::Unpin { name } => peer_link::unpin(&db, &t, &name, &cli.actor).await?,
                PeerCommand::Remove { name } => {
                    peers::set_state(&db, &t, &name, "removed", None, &cli.actor).await?;
                    println!(
                        "Removed {name}. On this control plane's signer, as its own user, run `fleetlayer-plane-signer \
                         forget <plane>` so its link proofs stop too."
                    );
                }
                PeerCommand::Pair { command } => {
                    let signer = settings.plane_signer.as_ref().map(|(node, _, _)| node.as_str());
                    match command {
                        PairCommand::Add {
                            peer,
                            local,
                            remote,
                            send,
                            receive,
                            allow_privileged,
                            allow_shared_node,
                            why,
                        } => {
                            let by = peer_msgs::By {
                                actor: &cli.actor,
                                signer_node: signer,
                                privileged_ok: why.as_deref().filter(|_| allow_privileged),
                                shared_ok: why.as_deref().filter(|_| allow_shared_node),
                            };
                            let app = cli_app(&db);
                            peer_msgs::add_pair(&app, &t, &peer, &local, &remote, &send, receive == "yes", &by)
                                .await
                                .map_err(anyhow::Error::msg)?;
                            if !peer.is_empty() {
                                println!(
                                    "Paired {local} with {remote} on {peer}. {peer}'s admin adds the same pair on their side \
                                     (local and remote swapped) before a message crosses."
                                );
                            }
                        }
                        PairCommand::List { peer } => {
                            for p in peer_msgs::pairs(&db, &t, peer.as_deref()).await {
                                let until = p["repliesUntil"]
                                    .as_i64()
                                    .and_then(|u| jiff::Timestamp::from_second(u).ok())
                                    .map(|u| format!("  (may reply until {u})"))
                                    .unwrap_or_default();
                                let peer = p["peer"].as_str().unwrap_or_default();
                                println!(
                                    "{:<16} {} -> {}  send {}, receive {}{}{until}",
                                    if peer.is_empty() { "(local)" } else { peer },
                                    p["local"].as_str().unwrap_or_default(),
                                    p["remote"].as_str().unwrap_or_default(),
                                    p["send"].as_str().unwrap_or_default(),
                                    if p["receive"] == true { "yes" } else { "no" },
                                    if p["allowedBy"] == true {
                                        ", allowed on a privileged or shared node"
                                    } else {
                                        ""
                                    },
                                );
                            }
                        }
                        PairCommand::Remove { peer, local, remote } => {
                            peer_msgs::remove_pair(&db, &t, &peer, &local, &remote, &cli.actor)
                                .await
                                .map_err(anyhow::Error::msg)?
                        }
                    }
                }
                PeerCommand::Open { agent, to, allow_privileged, allow_shared_node, why } => {
                    let by = peer_msgs::By {
                        actor: &cli.actor,
                        signer_node: settings.plane_signer.as_ref().map(|(node, _, _)| node.as_str()),
                        privileged_ok: why.as_deref().filter(|_| allow_privileged),
                        shared_ok: why.as_deref().filter(|_| allow_shared_node),
                    };
                    peer_msgs::open(&cli_app(&db), &t, &agent, &to, &by).await.map_err(anyhow::Error::msg)?;
                    println!(
                        "{agent} is open to {to}: it may reply to them, and write to this fleet's sessions only through local \
                         pairs (`peer pair add '' --local {agent} --remote <tab>@<node>`)."
                    );
                }
                PeerCommand::Close { agent, to } => {
                    peer_msgs::close(&db, &t, &agent, &to, &cli.actor).await.map_err(anyhow::Error::msg)?
                }
            }
            Ok(())
        }
        Command::Instructions { command } => {
            let t = people::tenant_or_first(&db, cli.tenant.as_deref()).await?;
            let when = |ms: i64| {
                jiff::Timestamp::from_millisecond(ms)
                    .map(|t| t.strftime("%Y-%m-%d %H:%M").to_string())
                    .unwrap_or_default()
            };
            match command {
                InstructionsCommand::Set { file, part } => {
                    let text = if file.as_os_str() == "-" {
                        std::io::read_to_string(std::io::stdin())?
                    } else {
                        std::fs::read_to_string(&file)
                            .map_err(|e| anyhow::anyhow!("reading {}: {e}", file.display()))?
                    };
                    anyhow::ensure!(
                        !text.trim().is_empty(),
                        "{} is empty: to remove the part, use clear",
                        file.display()
                    );
                    let hidden = instructions::hidden_chars(&text);
                    if !hidden.is_empty() {
                        eprintln!(
                            "Warning: the text has characters that don't show ({}). Agents read them; a person \
                             reading it doesn't see them. Remove them unless you meant them.",
                            hidden.join(", ")
                        );
                    }
                    match instructions::set(&db, &t.id, &part, Some(&text), &cli.actor).await? {
                        Some(v) => println!(
                            "Version {v}: {part} is {} bytes (about {} tokens). Nodes online get it within seconds.",
                            text.trim_end().len(),
                            instructions::approx_tokens(text.trim_end())
                        ),
                        None => println!("{part} already says that: nothing changed."),
                    }
                }
                InstructionsCommand::Clear { part } => {
                    match instructions::set(&db, &t.id, &part, None, &cli.actor).await? {
                        Some(v) => println!("Version {v}: {part} removed."),
                        None => println!("There's no {part} part."),
                    }
                }
                InstructionsCommand::Show { node: Some(node) } => {
                    let parts = instructions::parts(&db, &t.id).await?;
                    match instructions::compose(&parts, &node) {
                        Some(text) => {
                            eprintln!(
                                "{node} gets {} bytes, about {} tokens:",
                                text.len(),
                                instructions::approx_tokens(&text)
                            );
                            println!("{text}");
                        }
                        None => println!("{node} gets no instructions."),
                    }
                }
                InstructionsCommand::Show { node: None } => {
                    let v = instructions::version(&db, &t.id).await?;
                    if v == 0 {
                        println!(
                            "No fleet instructions: nothing is written on any node. Set some with `instructions set`."
                        );
                        return Ok(());
                    }
                    let parts = instructions::parts(&db, &t.id).await?;
                    println!("Version {v}.");
                    let total: usize = parts.iter().map(|(_, t)| t.len()).sum();
                    for (p, text) in &parts {
                        println!("  {p}: {} bytes, about {} tokens", text.len(), instructions::approx_tokens(text));
                    }
                    println!("  together: {} of {} KB", total.div_ceil(1024), instructions::MAX_BYTES / 1024);
                    let applied = instructions::applied(&db, &t.id).await?;
                    if !applied.is_empty() {
                        println!("Nodes:");
                    }
                    for (node, have, at, error) in applied {
                        let state = if have == v { "current".to_string() } else { format!("at version {have}") };
                        println!(
                            "  {node}: {state}{}{}",
                            at.map(|a| format!(", written {}", when(a))).unwrap_or_default(),
                            error.map(|e| format!(" ({e})")).unwrap_or_default()
                        );
                    }
                }
                InstructionsCommand::Proposals { all } => {
                    let list = proposals::list(&db, &t.id, all).await?;
                    if list.is_empty() {
                        println!("{}", if all { "No proposals." } else { "No proposals waiting." });
                    }
                    for p in list {
                        println!(
                            "{}  {}  {} for {} (based on version {}, {} bytes)  {}{}",
                            p["id"].as_str().unwrap_or("?"),
                            when(p["at"].as_i64().unwrap_or(0)),
                            p["by"].as_str().unwrap_or("?"),
                            p["part"].as_str().unwrap_or("?"),
                            p["base"],
                            p["bytes"],
                            p["status"].as_str().unwrap_or("?"),
                            match p["status"].as_str() {
                                Some("pending") => format!(": approval {}", p["approval"].as_str().unwrap_or("?")),
                                _ => p["outcome"].as_str().map(|o| format!(": {o}")).unwrap_or_default(),
                            }
                        );
                    }
                }
                InstructionsCommand::Proposers { command } => match command {
                    ProposersCommand::Allow { pattern } => {
                        proposals::allow_proposer(&db, &t.id, &pattern, &cli.actor).await?;
                        println!("Sessions matching {pattern} may propose fleet instructions, outside data or not.");
                    }
                    ProposersCommand::Remove { pattern } => {
                        if proposals::remove_proposer(&db, &t.id, &pattern).await? {
                            println!("Removed {pattern}.");
                        } else {
                            println!("{pattern} wasn't allowed.");
                        }
                    }
                    ProposersCommand::List => {
                        let list = proposals::proposers(&db, &t.id).await?;
                        if list.is_empty() {
                            println!("None: sessions that read outside data can't propose.");
                        }
                        for (p, by, at) in list {
                            println!("{p}  allowed by {by} on {}", when(at));
                        }
                    }
                },
                InstructionsCommand::History { limit } => {
                    for c in instructions::history(&db, &t.id, limit).await? {
                        let what = match &c.text {
                            Some(text) => format!("set, {} bytes", text.len()),
                            None => "removed".into(),
                        };
                        println!("{:>4}  {}  {}  {}  by {}", c.version, when(c.at), c.part, what, c.by);
                    }
                }
            }
            Ok(())
        }
        Command::Fallback { channel, target, trouble, subject: Some(pattern), none } => {
            anyhow::ensure!(!trouble, "--subject is for one channel's subjects, not --trouble");
            let Some(channel) = channel else { anyhow::bail!("give the channel the subjects are on") };
            anyhow::ensure!(channel != unheard::TROUBLE_FALLBACK, "* isn't a channel");
            anyhow::ensure!(none != target.is_some(), "give a target or --none");
            if let Some(t) = &target {
                anyhow::ensure!(route::split_target(t).is_some(), "{t} isn't <tab>@<node>");
            }
            unheard::set_subject_fallback(&db, t, &channel, &pattern, target.as_deref()).await
        }
        Command::Fallback { channel, target, trouble, subject: None, none } => {
            if let (true, Some(set)) = (trouble, &settings.trouble_fallback) {
                anyhow::bail!("control.yaml sets trouble_fallback: {set}; change it there");
            }
            // With --trouble, the one name given is the target.
            let (channel, target) = match (trouble, channel, target) {
                (true, Some(target), None) => (unheard::TROUBLE_FALLBACK.to_string(), Some(target)),
                (true, None, None) => (unheard::TROUBLE_FALLBACK.to_string(), None),
                (true, Some(_), Some(_)) => anyhow::bail!("--trouble takes only a target: it's for every channel"),
                (false, Some(channel), target) => {
                    anyhow::ensure!(channel != unheard::TROUBLE_FALLBACK, "* isn't a channel: use --trouble");
                    (channel, target)
                }
                (false, None, _) => anyhow::bail!("give a channel, or --trouble"),
                (true, None, Some(_)) => unreachable!("clap fills the channel first"),
            };
            anyhow::ensure!(none != target.is_some(), "give a target or --none");
            if let Some(t) = &target {
                anyhow::ensure!(route::split_target(t).is_some(), "{t} isn't <tab>@<node>");
            }
            db::set_fallback(&db, t, &channel, target.as_deref()).await
        }
    }
}

/// The audit log's retention from the settings file, if one is set.
fn audit_retention(settings: &settings::Settings) -> Option<audit::retention::Retention> {
    settings
        .audit_retention_days
        .map(|days| audit::retention::Retention { days, archive: settings.audit_archive_dir.clone() })
}

fn read_key(path: Option<&std::path::Path>) -> anyhow::Result<Option<Vec<u8>>> {
    match path {
        Some(p) => {
            let k = std::fs::read_to_string(p).map_err(|e| anyhow::anyhow!("reading {}: {e}", p.display()))?;
            anyhow::ensure!(k.trim().len() >= 32, "{}: the audit key should be at least 32 characters", p.display());
            Ok(Some(k.trim().as_bytes().to_vec()))
        }
        None => Ok(None),
    }
}

/// The move proof's file, next to the database (`serve` sets it).
static PROOF_FILE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// `GET /v1/move-proof?nonce=…`: whether this control plane holds the state a move's `link/moved` named (200
/// `{"confirmed": bool}`), else 404. No token: a node asks before it sends one (`settings::PROOF`).
async fn move_proof(
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let found = PROOF_FILE.get().zip(q.get("nonce")).and_then(|(f, n)| settings::proof(f, n));
    match found {
        Some(confirmed) => axum::Json(serde_json::json!({ "confirmed": confirmed })).into_response(),
        None => axum::http::StatusCode::NOT_FOUND.into_response(),
    }
}

async fn serve(
    app: Arc<App>,
    listen: SocketAddr,
    hooks_listen: SocketAddr,
    door: Option<(SocketAddr, Vec<(std::net::IpAddr, u8)>)>,
    moved_to: Option<PathBuf>,
    tls: Option<tls::Started>,
) -> anyhow::Result<()> {
    let api = Router::new()
        .route("/healthz", get(api::healthz))
        .route("/version", get(version))
        .route("/v1/contracts", get(contracts))
        .route("/.well-known/fleetlayer", get(api::well_known))
        .route("/.well-known/fleetlayer-plane", get(plane::well_known))
        .route("/.well-known/fleetlayer-plane-root", get(plane_root::well_known))
        .route("/v1/plane/root", axum::routing::post(plane_root::post_version))
        .route("/v1/plane/root/setup", axum::routing::post(plane_root::post_setup))
        .route("/v1/plane/init", axum::routing::post(plane::post_init))
        .route("/v1/seal-keys", get(plane_root::get_seal_keys).post(plane_root::post_seal_key))
        .route("/.well-known/fleetlayer-key-log", get(key_proof::get))
        .route("/v1/key-log/bindings", axum::routing::post(key_proof::post))
        .route("/v1/key-log/checkpoint", get(key_proof::get_checkpoint))
        .route("/v1/key-log/leaves", get(key_proof::get_leaves))
        .route("/v1/key-log/subjects", get(key_subjects::get))
        .route(
            "/v1/chains",
            get(chains::get_by_owner).post(chains::post).layer(axum::extract::DefaultBodyLimit::max(chains::MAX_BODY)),
        )
        .route(
            "/v1/chains/challenge",
            axum::routing::post(chains::post_challenge).layer(axum::extract::DefaultBodyLimit::max(chains::MAX_BODY)),
        )
        .route(
            "/v1/devices/pair",
            axum::routing::post(pairing::post_pair).layer(axum::extract::DefaultBodyLimit::max(pairing::MAX_BODY)),
        )
        .route(
            "/v1/chains/verify",
            axum::routing::post(chains::post_verify).layer(axum::extract::DefaultBodyLimit::max(chains::MAX_BODY)),
        )
        .route("/v1/chains/cards/{invite}", get(chain_cards::get))
        .route("/v1/chains/enrolments", axum::routing::post(chain_enrolments::create))
        .route("/v1/chains/enrolments/join", axum::routing::post(chain_enrolments::join))
        .route("/v1/chains/enrolments/{id}", axum::routing::delete(chain_enrolments::delete))
        .route(
            "/v1/chains/enrolments/{id}/messages",
            get(chain_enrolments::get)
                .post(chain_enrolments::post)
                .layer(axum::extract::DefaultBodyLimit::max(chain_enrolments::MAX_MESSAGE)),
        )
        .route(
            "/v1/chains/pending",
            axum::routing::post(chain_cards::post).layer(axum::extract::DefaultBodyLimit::max(chains::MAX_BODY)),
        )
        .route("/v1/chains/{id}", get(chains::get))
        .route("/v1/peer", get(peers::upgrade))
        .route("/v1/peers/join", axum::routing::post(peers::post_join))
        .route("/v1/peer/guest", get(guests::upgrade))
        .route("/v1/peers/connect", axum::routing::post(guests::post_connect))
        .route("/join/{door}", get(guests::get_join))
        .route("/livez", get(api::livez))
        .route("/v1/move-proof", get(move_proof))
        .route("/v1/link", get(link::upgrade))
        .route("/v1/stream/{id}", get(streams::upgrade))
        .route("/v1/fleet", get(api::get_fleet))
        .route("/v1/handoffs", get(api::get_handoffs))
        .route("/v1/handoffs/{id}", get(api::get_handoff))
        .route("/v1/events", get(api::get_events))
        .route("/v1/subscriptions", get(api::get_subscriptions))
        .route("/v1/endpoints", get(api::get_endpoints))
        .route("/v1/summaries", get(api::get_summaries))
        .route("/v1/sessions/{id}/catchup", axum::routing::post(api::post_catchup))
        .route("/v1/search", axum::routing::post(api::post_search))
        .route("/v1/sessions/act", axum::routing::post(api::post_session_act))
        .route("/v1/sessions/say", axum::routing::post(api::post_say))
        .route("/v1/sessions/browser/view", axum::routing::post(browser_view::post_view))
        .route("/v1/shares", axum::routing::get(shares::get).post(shares::post))
        .route("/v1/mentions", axum::routing::post(mentions::post))
        .route("/v1/shares/people", axum::routing::get(shares::get_people))
        .route("/v1/shares/hosted", axum::routing::get(shares::get_hosted))
        .route("/v1/shares/{id}/end", axum::routing::post(shares::post_end))
        .route("/v1/sessions/interrupt", axum::routing::post(api::post_interrupt))
        .route("/v1/sessions/send-now", axum::routing::post(api::post_send_now))
        .route("/v1/plugins/call", axum::routing::post(plugin_calls::post))
        .route("/v1/sessions/restart", axum::routing::post(api::restart::post_restart))
        .route(
            "/v1/nodes/restart",
            axum::routing::post(api::restart::post_node_restart).delete(api::restart::delete_node_restart),
        )
        .route("/v1/sessions/withdraw", axum::routing::post(api::post_withdraw))
        .route("/v1/sessions/clear-input", axum::routing::post(api::post_clear_input))
        .route("/v1/sessions/model", axum::routing::post(api::model::post_model))
        .route("/v1/sessions/command", axum::routing::post(api::model::post_command))
        .route("/v1/sessions/rename", axum::routing::post(api::rename::post_rename))
        .route("/v1/sessions/send-anyway", axum::routing::post(send_anyway::post_send_anyway))
        .route("/v1/sessions/resume", axum::routing::post(api::post_resume))
        .route("/v1/sessions/start", get(new_session::get).post(new_session::post))
        .route("/v1/sessions/answer", axum::routing::post(devices::post_answer))
        .route("/v1/sessions/form-answer", axum::routing::post(forms::post_form_answer))
        .route("/v1/sessions/form-typing", axum::routing::post(forms::post_form_typing))
        .route("/v1/sessions/mark", axum::routing::post(devices::post_mark))
        .route("/v1/me/view", get(devices::get_view).put(devices::put_view))
        .route("/v1/me/notifications", get(notifications::get).put(notifications::put))
        .route("/v1/me/notify", get(notify::get).put(notify::put))
        .route("/v1/icons/{hash}", get(icon_images::get))
        .route("/v1/sessions/timeline", get(devices::get_timeline))
        .route("/v1/sessions/record", get(devices::get_record))
        .route("/v1/sessions/subagents", get(devices::get_subagents))
        .route("/v1/sessions/image", get(devices::get_image))
        .route("/v1/me", get(devices::get_me))
        .route("/v1/me/push", axum::routing::put(push::put).delete(push::delete))
        .route("/v1/secrets/put", axum::routing::post(secret_put::post_put))
        .route("/v1/devices", get(devices::get_devices))
        .route("/v1/devices/{id}", axum::routing::delete(devices::delete_device))
        .route("/v1/token", get(api::get_token))
        .route("/v1/people", get(api::get_people))
        .route("/v1/people/{action}", axum::routing::post(api::post_people))
        .route("/v1/outside-agents", get(api_outside::list).post(api_outside::add))
        .route("/v1/outside-agents/{address}", axum::routing::delete(api_outside::remove))
        .route("/v1/outside-agents/{address}/key", axum::routing::post(api_outside::rotate))
        .route("/v1/outside-agents/{address}/inbox", get(api_outside::inbox).delete(api_outside::clear))
        .route("/v1/guests", get(api::get_guests))
        .route("/v1/guests/{name}/decline", axum::routing::post(api::post_guest_decline))
        .route("/v1/guests/{name}/promote", axum::routing::post(api::post_guest_promote))
        .route("/v1/policy", get(api::get_policy).post(signed_policy::post))
        .route("/v1/policy/head", get(signed_policy::get_head))
        .route("/v1/policy/versions", get(signed_policy::get_versions))
        .route("/v1/access", get(api::get_access))
        .route("/v1/links", get(api::get_links).post(api::post_link))
        .route("/v1/nodes/ownerless", get(api::get_ownerless))
        .route("/v1/nodes/join", axum::routing::post(node_tokens::post_join))
        .route("/v1/links/{name}", axum::routing::delete(api::delete_link))
        .route("/v1/readings", get(api::get_readings))
        .route("/v1/usage/trend", get(api::get_usage_trend))
        .route("/v1/tools", get(api::get_tools))
        .route("/v1/approvals", get(api::get_approvals))
        .route("/v1/todo", get(todo::get_todo))
        .route("/v1/todo/{id}/snooze", axum::routing::post(todo::post_snooze).delete(todo::delete_snooze))
        .route("/v1/todo/{id}/note", axum::routing::post(todo::post_note))
        .route("/v1/todo/{id}/done", axum::routing::post(todo::post_done))
        .route("/v1/todo/done", get(todo_done::get_done))
        .route("/v1/todo/done/{id}/note", axum::routing::post(todo_done::post_followup))
        .route("/v1/audit/verify", get(api::get_audit_verify))
        .route("/v1/messages", axum::routing::post(api::post_message))
        .route("/v1/approvals/{id}", get(api::get_approval).post(api::post_approval))
        .route("/v1/approvals/{id}/revoke", axum::routing::post(api::post_approval_revoke))
        .route("/v1/approver_keys", get(api::get_approver_keys).post(api::post_approver_key))
        .route("/v1/approver_keys/{id}", axum::routing::delete(api::delete_approver_key))
        .route(
            "/v1/browser_keys",
            get(browser_keys::list)
                .post(browser_keys::post)
                .layer(axum::extract::DefaultBodyLimit::max(browser_keys::MAX_BODY)),
        )
        .route(
            "/v1/browser_keys/list",
            axum::routing::post(browser_keys::list_signed)
                .layer(axum::extract::DefaultBodyLimit::max(browser_keys::MAX_BODY)),
        )
        .route(
            "/v1/browser_keys/challenge",
            axum::routing::post(browser_login::challenge)
                .layer(axum::extract::DefaultBodyLimit::max(browser_keys::MAX_BODY)),
        )
        .route(
            "/v1/browser_keys/verify",
            axum::routing::post(browser_login::verify)
                .layer(axum::extract::DefaultBodyLimit::max(browser_keys::MAX_BODY)),
        )
        .route("/v1/browser_keys/{kid}/status", get(browser_login::status))
        .route(
            "/v1/browser_keys/{kid}",
            axum::routing::delete(browser_keys::delete)
                .layer(axum::extract::DefaultBodyLimit::max(browser_keys::MAX_BODY)),
        )
        .route("/v1/support/windows", get(support::get_windows).post(support::post_window))
        .route("/v1/support/windows/{id}", get(support::get_window).delete(support::delete_window))
        .route("/v1/support/windows/{id}/close", axum::routing::post(support::post_close))
        .route("/v1/support/read/{what}", get(support::get_read))
        .route("/v1/windows", get(api::get_windows))
        .route("/v1/windows/{role}", axum::routing::delete(api::delete_window))
        .route("/v1/signin/person", axum::routing::post(signin::post_person))
        .route("/v1/signin/invite_check", axum::routing::post(signin::post_invite_check))
        .route("/v1/signin/invite_redeem", axum::routing::post(signin::post_invite_redeem))
        .route("/v1/signin/check", axum::routing::post(signin::post_check))
        .route("/v1/signin/workload_check", axum::routing::post(signin::post_workload_check))
        .route("/v1/signin/event", axum::routing::post(signin::post_event))
        .route("/v1/signin/device", axum::routing::post(signin::post_device))
        .route("/v1/signin/signed_out", axum::routing::post(signin::post_signed_out))
        .route("/v1/signin/passkey", axum::routing::post(signin::post_passkey))
        .route("/v1/signin/approval_view", axum::routing::post(signin::post_approval_view))
        .route("/v1/signin/approver_key", axum::routing::post(signin::post_approver_key))
        .route("/v1/signin/stepup", axum::routing::post(signin::post_stepup))
        .route("/v1/signin/enrol_confirm", axum::routing::post(signin::post_enrol_confirm))
        .route("/v1/signin/join", axum::routing::post(signin::post_join))
        .route("/v1/signin/teams_sync", axum::routing::post(signin::post_teams_sync))
        .route("/v1/signin/secrets/put", axum::routing::post(secret_put::post_signin_put))
        .route("/", get(home))
        .layer(axum::middleware::from_fn(outside_agents::refuse_keys))
        .layer(axum::middleware::from_fn(app_contract::layer))
        .layer(axum::middleware::from_fn(fleetlayer_web::style_errors))
        .with_state(app.clone());
    // An outside agent's key is refused on the hooks' listener too (sc-12800).
    let hooks = hooks::router(app.clone()).layer(axum::middleware::from_fn(outside_agents::refuse_keys));
    tls::spawn(tls, api.clone(), hooks.clone(), app.clone())?;
    let api_listener = tokio::net::TcpListener::bind(listen).await?;
    let hooks_listener = tokio::net::TcpListener::bind(hooks_listen).await?;
    // The addresses bound, so port 0 (any free port) says which one it got.
    let (listen, hooks_listen) = (api_listener.local_addr()?, hooks_listener.local_addr()?);
    tracing::info!(%listen, %hooks_listen, "fleetlayer-control listening");
    // The door (sc-12801): outside agents' own listener, on only when it's set.
    let door = match door {
        Some((addr, trusted)) => {
            let l = tokio::net::TcpListener::bind(addr).await?;
            tracing::info!(door_listen = %l.local_addr()?, "the door for outside agents is open");
            Some((l, door::router(app.clone(), trusted)))
        }
        None => None,
    };
    tokio::spawn({
        let app = app.clone();
        async move {
            shutdown_signal().await;
            // `fleetlayer move control` leaves the new address here before stopping this copy: every linked node is
            // told, tries it, and keeps it once it links there (else it comes back here).
            if let Some((url, proof)) = moved_to.as_deref().and_then(settings::read_moved_to) {
                let n = app.links.tell_moved(&url, &proof).await;
                tracing::info!(%url, nodes = n, "moved: told the linked nodes the new address");
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            tracing::info!("shutting down: closing node links and streams");
            app.links.close_all();
        }
    });
    let stop = |app: Arc<App>| async move { app.links.closed().await };
    let servers = async {
        tokio::try_join!(
            async {
                // The connection's address, for limits per address (`node_tokens::source`).
                axum::serve(api_listener, api.into_make_service_with_connect_info::<std::net::SocketAddr>())
                    .with_graceful_shutdown(stop(app.clone()))
                    .await
                    .map_err(anyhow::Error::from)
            },
            async {
                axum::serve(hooks_listener, hooks)
                    .with_graceful_shutdown(stop(app.clone()))
                    .await
                    .map_err(anyhow::Error::from)
            },
            async {
                match door {
                    // The connection's address: the door's limit on bad keys is per client.
                    Some((l, router)) => {
                        axum::serve(l, router.into_make_service_with_connect_info::<std::net::SocketAddr>())
                            .with_graceful_shutdown(stop(app.clone()))
                            .await
                            .map_err(anyhow::Error::from)
                    }
                    None => Ok(()),
                }
            },
        )
    };
    // Requests still open a few seconds after the signal are cut: Kubernetes, launchd and systemd all wait longer.
    tokio::select! {
        r = servers => { r?; }
        _ = async {
            app.links.closed().await;
            tokio::time::sleep(SHUTDOWN_REQUESTS).await;
        } => tracing::warn!("requests still open {SHUTDOWN_REQUESTS:?} after the signal; stopping anyway"),
    }
    // Each link sends its close frame and leaves the map; give them a moment.
    let drained = tokio::time::timeout(SHUTDOWN_LINKS, async {
        while !app.links.nodes.lock().await.is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    if drained.is_err() {
        tracing::warn!("node links still open {SHUTDOWN_LINKS:?} after the signal; stopping anyway");
    }
    // Close the database's connections, the checkpoints' own first, so SQLite checkpoints its write-ahead log into
    // the database file as the last one closes.
    checkpoint::stop().await;
    app.db.close().await;
    tracing::info!("stopped");
    Ok(())
}

/// How long open requests get to finish after SIGTERM, and then node links to close.
const SHUTDOWN_REQUESTS: Duration = Duration::from_secs(3);
const SHUTDOWN_LINKS: Duration = Duration::from_secs(2);

/// SIGTERM (Kubernetes, systemd, launchd) or SIGINT (Ctrl-C). Without a handler, the control plane as PID 1 in a
/// container ignores SIGTERM and is killed only when the grace period ends.
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = term.recv() => {}
                    _ = tokio::signal::ctrl_c() => {}
                }
            }
            Err(e) => {
                tracing::warn!("can't listen for SIGTERM: {e}");
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// The database to use when none is named: the one `fleetlayer up` makes.
fn default_db(home: &std::path::Path) -> PathBuf {
    home.join(".local/state/fleetlayer/control/control.db")
}

/// Commands that only read the database. They open it without migrating or writing, so they never take the write
/// lock from a running server (`db::open_read_only`).
fn reads_only(c: &Command) -> bool {
    matches!(
        c,
        Command::Audit { command: AuditCommand::Verify { .. } | AuditCommand::Tail { .. } }
            | Command::Acl {
                command: AclCommand::Explain { .. }
                    | AclCommand::Suggest { .. }
                    | AclCommand::Show
                    | AclCommand::Log { .. }
                    | AclCommand::Test { .. }
            }
            | Command::Node { command: NodeCommand::List }
            | Command::Role { command: RoleCommand::List }
            | Command::Endpoint { command: EndpointCommand::List }
            | Command::OutsideAgent { command: OutsideAgentCommand::List | OutsideAgentCommand::Inbox { .. } }
            | Command::Token { command: TokenCommand::List }
            | Command::Device { command: DeviceCommand::List { .. } }
            | Command::Signin { command: SigninCommand::Tokens }
            | Command::Approvals { command: ApprovalsCommand::List { .. } }
            | Command::Shares { command: SharesCommand::List { .. } }
            | Command::Tools { .. }
            | Command::Instructions {
                command: InstructionsCommand::Show { .. }
                    | InstructionsCommand::History { .. }
                    | InstructionsCommand::Proposals { .. }
                    | InstructionsCommand::Proposers { command: ProposersCommand::List },
            }
            | Command::Tenant { command: TenantCommand::List }
            | Command::Person { command: PersonCommand::List }
            | Command::Member { command: MemberCommand::List }
            | Command::Team { command: TeamCommand::List }
            | Command::Agent { command: AgentCommand::List }
            | Command::Invite { command: InviteCommand::List }
            | Command::Peer {
                command: PeerCommand::List { .. }
                    | PeerCommand::Pair { command: PairCommand::List { .. } }
                    | PeerCommand::Guests { command: GuestsCommand::List }
            }
    )
}

/// A GitHub signing secret from a file: its text, trimmed, not empty.
fn read_signing_secret(path: &std::path::Path) -> anyhow::Result<String> {
    let s = std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("reading {}: {e}", path.display()))?;
    let s = s.trim().to_string();
    anyhow::ensure!(!s.is_empty(), "{} is empty", path.display());
    Ok(s)
}

/// What `invite add` tells the person who ran it: with a sign-in service (`signin:` in control.yaml), the link to send
/// (the code stays alone on stdout for scripts).
fn invite_note(handle: &str, code: &str, signin: Option<&str>) -> String {
    let days = people::INVITE_DAYS;
    match signin.map(|s| s.trim_end_matches('/')).filter(|s| !s.is_empty()) {
        Some(s) => format!(
            "An invite for {handle}, valid {days} days. Send them this link; it works once and isn't shown again:\n{s}/invite?code={code}"
        ),
        None => format!("An invite for {handle}, valid {days} days. The code above isn't shown again."),
    }
}

#[cfg(test)]
mod invite_note_tests {
    #[test]
    fn an_invite_names_its_link_when_a_sign_in_service_is_set() {
        let n = super::invite_note("masha", "fli_x", Some("https://signin.example.com/"));
        assert!(n.ends_with("\nhttps://signin.example.com/invite?code=fli_x"), "{n}");
        assert!(super::invite_note("masha", "fli_x", None).contains("The code above"));
        assert!(!super::invite_note("masha", "fli_x", Some("")).contains("http"));
    }
}

/// The `fleetlayer-control …` commands skills tell agents to run (`plugins/signin/skill`), checked against this command
/// line, as `fleetlayer-cli`'s `skill_commands` does for `fleetlayer …`.
#[cfg(test)]
#[path = "../../fleetlayer-cli/src/skill_check.rs"]
mod skill_check;

#[cfg(test)]
mod skill_command_tests {
    use clap::CommandFactory;

    use super::Cli;
    use super::skill_check::{check, invocations, problems, problems_under};

    #[test]
    fn every_control_command_agents_are_told_to_run_exists() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let (seen, problems) = problems(&root, "fleetlayer-control", &Cli::command());
        assert!(seen > 2, "found only {seen} fleetlayer-control commands in the skills: is the search broken?");
        assert!(problems.is_empty(), "skills or docs name commands that don't exist:\n{}", problems.join("\n"));
    }

    /// `fleetlayer admin …` runs this binary with the rest of its words, so those are checked against this command line.
    #[test]
    fn every_fleetlayer_admin_command_exists() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let (seen, problems) = problems_under(&root, "fleetlayer", Some("admin"), &Cli::command());
        assert!(seen > 50, "found only {seen} fleetlayer admin commands in the docs: is the search broken?");
        assert!(problems.is_empty(), "skills or docs name admin commands that don't exist:\n{}", problems.join("\n"));
    }

    #[test]
    fn the_check_knows_the_global_flags() {
        let w = |s: &str| invocations(s, "fleetlayer-control").remove(0);
        let cmd = Cli::command();
        assert_eq!(check(&cmd, &w("fleetlayer-control --tenant acme invite add --handle a --team t")), None);
        assert_eq!(check(&cmd, &w("fleetlayer-control member role a admin --tenant acme")), None);
        assert!(check(&cmd, &w("fleetlayer-control invite add --hande a")).unwrap().contains("no flag --hande"));
        assert!(check(&cmd, &w("fleetlayer-control signin rotate")).unwrap().contains("no subcommand rotate"));
    }
}

/// `/` in a browser: what this address is, on a styled page (it serves only machines and apps otherwise).
async fn home(headers: axum::http::HeaderMap) -> axum::response::Response {
    use axum::response::IntoResponse;
    if !fleetlayer_web::is_navigation(&headers) {
        return axum::http::StatusCode::NOT_FOUND.into_response();
    }
    fleetlayer_web::pane_response(
        axum::http::StatusCode::OK,
        "Fleetlayer control plane",
        Some(fleetlayer_web::Mark::Info),
        "Fleetlayer's control plane",
        "<p>This address is where your machines, apps and the dashboard connect. There's nothing to open here: \
         your fleet is on your dashboard.</p>",
    )
}

/// `GET /version`: the build, `{version, commit}` (commit null when the build doesn't know it), for a deployer that
/// checks which build answers.
async fn version() -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({
        "version": fleetlayer_protocol::build::VERSION,
        "commit": fleetlayer_protocol::build::commit(),
    }))
}

/// `GET /v1/contracts`: every contract this build speaks, with the versions it accepts and its capabilities
/// (docs/compatibility.md), for an app or a peer to read before it connects. Asks no sign-in, like `/version`: it
/// says no more than which build answers.
async fn contracts() -> axum::Json<serde_json::Value> {
    axum::Json(fleetlayer_protocol::contract::registry_json())
}

#[cfg(test)]
mod home_tests {
    use axum::http::{HeaderMap, StatusCode};

    /// An app or a peer can read which versions of each contract this control plane speaks before it connects.
    #[tokio::test]
    async fn the_plane_answers_with_the_contracts_it_speaks() {
        let axum::Json(v) = super::contracts().await;
        let link = v["contracts"].as_array().unwrap().iter().find(|c| c["name"] == "link").unwrap().clone();
        let c = fleetlayer_protocol::contract::get("link");
        assert_eq!(link["versions"], serde_json::json!([c.oldest, c.version]));
        assert_eq!(v["build"]["version"], fleetlayer_protocol::build::VERSION);
    }

    /// The control plane's address opened in a browser: a styled page, never a white bare 404 (sc-9172).
    #[tokio::test]
    async fn a_browser_at_the_control_planes_address_gets_a_styled_page() {
        let mut h = HeaderMap::new();
        h.insert("sec-fetch-mode", "navigate".parse().unwrap());
        let r = super::home(h).await;
        assert_eq!(r.status(), StatusCode::OK);
        let b = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
        fleetlayer_web::check_page(&String::from_utf8_lossy(&b), None).unwrap();
        assert_eq!(super::home(HeaderMap::new()).await.status(), StatusCode::NOT_FOUND);
    }
}
