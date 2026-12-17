//! The node's link to the control plane: JSON-RPC over one WebSocket (`/v1/link`, the node's token as a bearer token).
//! `docs/link.md` describes it.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ext::{DeliveryKind, From};

#[path = "link_settings.rs"]
mod settings;
pub use settings::{Icon, NotifySettings};
#[path = "link_search.rs"]
mod search;
pub use search::{
    TRANSCRIPT_QUERY_CHARS, TRANSCRIPT_QUERY_WORDS, TRANSCRIPT_SEARCH_MAX, TranscriptHit, TranscriptHits,
    TranscriptQuery, TranscriptSearch, TranscriptSearchAll, TranscriptSearchServe, transcript_query_problem,
};

pub mod method {
    /// Node → control plane, first: `Hello` → `Welcome`.
    pub const HELLO: &str = "link/hello";
    /// Node → control plane, before its hello: `{}` → `Challenge`, which the hello's `signKeyProof` signs.
    pub const CHALLENGE: &str = "link/challenge";
    /// Node → control plane (notifications): the node's whole session list, one session, a session gone.
    pub const SESSIONS: &str = "link/sessions";
    pub const SESSION: &str = "link/session";
    pub const SESSION_GONE: &str = "link/session_gone";
    /// Node → control plane: a message to a session on another node. `SendRequest` → `Delivered`.
    pub const SEND: &str = "link/send";
    /// Node → control plane: publish an event. `Event` → `PublishResult`.
    pub const PUBLISH: &str = "link/publish";
    pub const SUBSCRIBE: &str = "link/subscribe";
    pub const UNSUBSCRIBE: &str = "link/unsubscribe";
    pub const SUBSCRIPTIONS: &str = "link/subscriptions";
    /// Node → control plane: a watch for one of its sessions: the first matching event, once, or a notice at the
    /// deadline. `WatchRequest` → `{id, expiresAt}`, or `{fired: true, summary, event}` when it already holds.
    pub const WATCH: &str = "link/watch";
    /// Node → control plane: remove one of its sessions' watches. `{id}` → `{removed}`.
    pub const UNWATCH: &str = "link/unwatch";
    /// Node → control plane: its sessions' watches. `{}` → `{watches}`.
    pub const WATCHES: &str = "link/watches";
    /// Node → control plane: the events one of its sessions missed (delivery failed: offline, busy) since it last
    /// read them, or with `all` every event it was sent; `peek` leaves them unread. `EventsRequest` → `{events}`.
    pub const EVENTS: &str = "link/events";
    /// Node → control plane: every node and session in the fleet.
    pub const FLEET: &str = "link/fleet";
    /// Node → control plane: whether one of its plugins may read for a person (`{caller: "plugin:<name>",
    /// forPerson}` → `{}`), as the policy's `act_for_people` says, before the node opens sealed summaries for them
    /// (sc-10505). Refused with `data.reason: "not_set_up"` where it may not.
    pub const ACT_FOR: &str = "link/act_for";
    /// Node → control plane: sessions anywhere in the fleet, ended ones too, whose tab, folder or summaries match a
    /// text (sc-8854). `{text}` → `{sessions: [{sessionId, node, tab, cwd, status, lastActiveAt, running,
    /// summary}]}`, only those the node may see.
    pub const FIND: &str = "link/find";
    /// Node → control plane (notification): `SummaryPush` without the node (the link knows it).
    pub const SUMMARY: &str = "link/summary";
    /// Node → control plane: search summaries. `{q, limit?}` → `{summaries: [...]}`.
    pub const SUMMARIES_SEARCH: &str = "link/summaries_search";
    /// Control plane → node: a session's catch-up from its summaries plugin. `{sessionId}` → `Catchup`.
    pub const CATCHUP: &str = "link/catchup";
    /// Node → control plane: open a stream to a tool another node shares. `ToolOpen` → `ToolOpened`.
    pub const TOOL_OPEN: &str = "link/tool_open";
    /// Control plane → node: start a shared tool for a caller and connect it to stream `streamId`. `ToolServe` → `{}`.
    pub const TOOL_SERVE: &str = "link/tool_serve";
    /// The control plane asks the node serving a session's browser to show that session's tab to a person's device
    /// (sc-9817): [`BrowserViewServe`].
    pub const BROWSER_VIEW_SERVE: &str = "link/browser_view_serve";
    /// The control plane passes a signed-in person's call to one of the node's plugins (`POST /v1/plugins/call`, a
    /// person releasing a lease from the dashboard): [`PluginCallServe`] → the plugin's answer. Only to a node that
    /// agreed the link capability `plugin-call`; the node refuses a method the plugin doesn't list for people.
    pub const PLUGIN_CALL_SERVE: &str = "link/plugin_call_serve";
    /// Node → control plane: may the caller of one of this node's tool streams make this tool call (the MCP gate,
    /// `docs/access-control.md`)? Decided as verb `call` on each target, audited, and filed for approval when an `ask:`
    /// rule matches. `ToolCall` → `ToolCallDecision`.
    pub const TOOL_CALL: &str = "link/tool_call";
    /// Node → control plane: open a stream to run a command another node shares (`docs/guides/shared-commands.md`).
    /// `CommandOpen` → `ToolOpened`.
    pub const COMMAND_OPEN: &str = "link/command_open";
    /// Control plane → node: take one run of a shared command from stream `streamId`. `CommandServe` → `{}`.
    pub const COMMAND_SERVE: &str = "link/command_serve";
    /// Node → control plane: may the caller of one of this node's command streams run it with these arguments?
    /// Decided as verb `run` on `command:<name>@<node>`, audited with the run's detail, and filed for approval when an
    /// `ask:` rule matches. `ToolCall` (no targets) → `ToolCallDecision`.
    pub const COMMAND_CALL: &str = "link/command_call";
    /// Node → control plane: open a stream to a session's terminal on another node. `TerminalOpen` → `ToolOpened`.
    pub const TERMINAL_OPEN: &str = "link/terminal_open";
    /// Control plane → node: start streaming one of its sessions' terminals into stream `streamId`. `TerminalServe` →
    /// `{}`.
    pub const TERMINAL_SERVE: &str = "link/terminal_serve";
    /// Node → control plane: sealed bundles for other nodes. `SyncPublishSealed` → `{results: [TargetResult]}`.
    pub const SYNC_PUBLISH: &str = "link/sync_publish";
    /// Node → control plane: targets this node no longer publishes `bundle` to, so whatever it owed them is dropped
    /// (only what it owed: rows another source owes stay). `{bundle, targets}` → `{dropped}`.
    pub const SYNC_DROPPED: &str = "link/sync_dropped";
    /// Control plane → node: a sealed bundle for this node. `SyncDeliver` → `{applied}`.
    pub const SYNC_DELIVER: &str = "link/sync_deliver";
    /// Node → control plane: a secret a person put, sealed to `target`'s keys on the putting device, for the plane to
    /// relay to `target` only if it's online (`fleetlayer secrets put`, sc-10117). `SecretPut` → `SecretPutResult`.
    /// Checked as `put_secret` on `secret:<name>@<target>`; the plane keeps none of it.
    pub const SECRET_PUT: &str = "link/secret_put";
    /// Control plane → node: a put secret (or its removal, or a probe of this node's post-quantum key) for this node.
    /// `SecretDeliver` → `SecretPutResult`.
    pub const SECRET_DELIVER: &str = "link/secret_deliver";
    /// Control plane → node (notification): a target that missed a bundle is back; publish it again for it.
    /// `{bundle, node}`.
    pub const SYNC_WANTED: &str = "link/sync_wanted";
    /// Node → control plane (notification): readings its plugins published. `{readings}`.
    pub const READINGS: &str = "link/readings";
    /// Node → control plane: the reading kinds this node's plugins want, replacing its earlier list. `{kinds}` →
    /// `{readings}` (the newest of each it may read).
    pub const READING_SUBSCRIBE: &str = "link/reading_subscribe";
    /// Node → control plane: the newest readings of `kinds` this node may read, without changing its subscription
    /// (`fleetlayer readings`, `fleetlayer-claude-accounts`). `{kinds}` → `{readings}`.
    pub const READING_LATEST: &str = "link/reading_latest";
    /// Control plane → node (notification): new readings of kinds it subscribed to. `{readings}`.
    pub const READING_UPDATE: &str = "link/reading_update";
    /// Control plane → node (notification): the addresses of the tenant's outside agents (`kiwi@muse`, sc-12802),
    /// `{addresses}`, replacing the earlier list. Sent when the node links and when the list changes. With names
    /// sealed, a message to one of them goes to the plane unsealed: it's no node's session, and the plane decides it.
    pub const OUTSIDE_AGENTS: &str = "link/outside_agents";
    /// Control plane → node: deliver to one of its sessions. `DeliverRequest` → `Delivered`.
    pub const DELIVER: &str = "link/deliver";
    /// Control plane → node: the session a sealed address names there (sc-9581: with `sealed_names`, the plane never
    /// reads the name). `ResolveRequest` → `{sessionId}`, or the node's refusal in words.
    pub const RESOLVE: &str = "link/resolve";
    /// Control plane → node: the tab one of its sessions last had, by session ID, from its registry or the tabs it
    /// keeps of ended sessions (sc-12076), so a resume the plane has no tab for is still decided under the session's
    /// own name. `{sessionId}` → `{tab?}`. Only to a node that agreed `session-tab`.
    pub const SESSION_TAB: &str = "link/session_tab";
    /// Control plane → node: deliver an event to one of its plugins (a subscription's target `plugin:<name>@<node>`).
    /// `EventDeliverRequest` → `{}`.
    pub const EVENT_DELIVER: &str = "link/event_deliver";
    /// Node → control plane: may this person or agent do this to something a tenant owns (a service's data, a page, an
    /// app)? Answered only if the node's `-@<node>` is a member of that tenant. `AccessCheck` → `AccessDecision`.
    pub const ACCESS_CHECK: &str = "link/access_check";
    /// Node → control plane (notification): the pages spaces its plugins host, `{spaces: [name]}`, replacing its earlier
    /// list. Sent when it links and when the list changes.
    pub const PAGES_SPACES: &str = "link/pages_spaces";
    /// Node → control plane: push a page into a space another node hosts (`fleetlayer pages push`), after `write` on
    /// `page:<space>/<name>`. `PagesOpen` → `ToolOpened`.
    pub const PAGES_OPEN: &str = "link/pages_open";
    /// Control plane → node: receive a page push into one of its spaces on stream `streamId`. `PagesServe` → `{}`.
    pub const PAGES_SERVE: &str = "link/pages_serve";
    /// Control plane → node: the plane's card from the signer plugin it names (federation stage 1), which needs the
    /// `plane.sign` grant. `PlaneCard` → `{card}`.
    pub const PLANE_CARD: &str = "link/plane_card";
    /// Control plane → node: one step of a join, for the signer plugin it names (federation stage 2), with the same
    /// grant. `PlaneJoin` → the signer's answer.
    pub const PLANE_JOIN: &str = "link/plane_join";
    /// Control plane → node: a link proof from the signer plugin (`PlaneLinkProof` → `{proof}`), same grant.
    pub const PLANE_LINK_PROOF: &str = "link/plane_link_proof";
    /// Control plane → node: the signer plugin's list of joined planes (`PlaneCard` → `{peers}`), same grant.
    pub const PLANE_PEERS: &str = "link/plane_peers";
    /// Control plane → node: make the plane's keys in a signer that waits for its owner (a hosted cell), around the
    /// recovery key's public half the owner's app sent (`PlaneInit` → `{plane}`), same grant. Asking again with the
    /// same key answers the same plane; another key is refused.
    pub const PLANE_INIT: &str = "link/plane_init";
    /// Control plane → node: the signer plugin's storage key for one purpose (`PlaneStorageKey` → `{from, key}`, the
    /// key sealed to the request's own X25519 key), same grant: what the control plane seals its push handles with at
    /// rest.
    pub const PLANE_STORAGE_KEY: &str = "link/plane_storage_key";
    /// Node → control plane: a session posts a reply in a page's chat, or reads its history (`fleetlayer pages reply`,
    /// `fleetlayer pages chat`), after `write` (a reply) or `read` (the history) on `page:<space>/<folder>`.
    /// `PagesChat` → the pages plugin's answer.
    pub const PAGES_CHAT: &str = "link/pages_chat";
    /// Node → control plane: put a statement the node signed with its sign key (`Hello::sign_key`) in the audit log
    /// (sc-9496). `AuditAppend` → `AuditReceipt`, or an error whose data is `{lastSeq}` when its `seq` isn't above the
    /// node's last one. Sending the same signed bytes again answers the receipt it already has, with a fresh
    /// consistency proof.
    pub const AUDIT_APPEND: &str = "link/audit_append";
    /// Node → control plane: the audit log's latest checkpoint, with a consistency proof from `since` when given, and
    /// the largest checkpoint its witnesses cosigned, with a proof from it to the latest. `AuditCheckpoint` →
    /// `AuditCheckpointReply`.
    pub const AUDIT_CHECKPOINT: &str = "link/audit_checkpoint";
    /// A session opens a page or a session to a person or a team, ends that, or lists the shares of one
    /// (`fleetlayer pages share`, `fleetlayer session share`). `ShareRequest` → `{share}`, `{pending, reason}`,
    /// `{ended}` or `{shares}`.
    pub const SHARE: &str = "link/share";
    /// A guest door's interviewer answers its guest ([`InterviewSay`] with `text`, `to` optional), node → control
    /// plane (sc-9183). Only from the session the control plane recorded for that guest.
    pub const INTERVIEW_REPLY: &str = "link/interview_reply";
    /// A guest door's interviewer writes a note about its guest ([`InterviewSay`]), node → control plane.
    pub const INTERVIEW_NOTE: &str = "link/interview_note";
    /// Control plane → interviewer node: an interview is over ([`InterviewEnd`]): close it, hand back its transcript
    /// and wipe what the session left, so the next guest's interview starts with nothing ([`InterviewEnded`]).
    pub const INTERVIEW_END: &str = "link/interview_end";
    /// Control plane → node: pass a chat reply or history read to the pages plugin that hosts the space.
    /// `PagesChatServe` → the plugin's answer.
    pub const PAGES_CHAT_SERVE: &str = "link/pages_chat_serve";
    /// Node → control plane: email a page to a person (`fleetlayer pages email`), after `email` on
    /// `page:<space>/<folder>`, to someone who turned page emails on. `PagesEmail` → `PagesEmailed`.
    pub const PAGES_EMAIL: &str = "link/pages_email";
    /// Control plane → node: make a page into an email, in the pages plugin hosting its space. `PagesEmailServe` →
    /// `PagesEmailRendered`.
    pub const PAGES_EMAIL_SERVE: &str = "link/pages_email_serve";
    /// Control plane → node: send an email the control plane allowed through the node's mail plugin (its `mailer`
    /// role). `MailSendServe` → `MailQueued`.
    pub const MAIL_SEND_SERVE: &str = "link/mail_send_serve";
    /// Node → control plane: start or resume a session on another node, after `start` on `<tab>@<node>`.
    /// `SessionStart` → `SessionStarted`.
    pub const SESSION_START: &str = "link/session_start";
    /// Node → control plane, before a start or resume on the node itself: `{caller}` (a tab or `-`). Refused, naming
    /// nodes with room, when the node's `capacity:` limits say it's full (`crate::room`); `{}` otherwise.
    pub const ROOM_CHECK: &str = "link/room_check";
    /// Node → control plane: `{node, caller, undo?, to?, why?}`, drain a node (`fleetlayer node drain`): it starts
    /// nothing new until undrained (`undo`). Answers its live sessions, each with a node with room to hand off to.
    pub const NODE_DRAIN: &str = "link/node_drain";
    /// Control plane → node: start or resume one of its sessions for a caller. `SessionServe` → `SessionStarted`.
    pub const SESSION_SERVE: &str = "link/session_serve";
    /// Node → control plane (notification): a session this node started or resumed itself for one of its sessions or
    /// its shell, to record as that caller's child. `SessionParent`.
    pub const SESSION_PARENT: &str = "link/session_parent";
    /// Node → control plane (notification): the node's account rotation moved one of its sessions to another account
    /// (closed it, then resumed it there). `SessionMoved`.
    pub const SESSION_MOVED: &str = "link/session_moved";
    /// Node → control plane: close a session on another node, after `close` on `<session>@<node>`.
    /// `SessionActRequest` (action `close`) → `SessionActed`.
    pub const SESSION_CLOSE: &str = "link/session_close";
    /// Node → control plane: answer a session's blocked prompt on another node, after `answer` on `<session>@<node>`.
    /// `SessionActRequest` (action `answer`) → `SessionActed`.
    pub const SESSION_ANSWER: &str = "link/session_answer";
    /// Node → control plane: type an allowlisted slash command into an idle session on another node, after
    /// `command` on `<session>@<node>`. `SessionActRequest` (action `command`) → `SessionActed`.
    pub const SESSION_COMMAND: &str = "link/session_command";
    /// Node → control plane: interrupt a working session on another node (its Esc), after `interrupt` on
    /// `<session>@<node>`. `SessionActRequest` (action `interrupt`) → `SessionActed`.
    pub const SESSION_INTERRUPT: &str = "link/session_interrupt";
    /// Node → control plane: have a working session on another node read its queued messages now (Claude Code's send
    /// now), after `interrupt` on `<session>@<node>`. `SessionActRequest` (action `send_now`) → `SessionActed`.
    pub const SESSION_SEND_NOW: &str = "link/session_send_now";
    /// Node → control plane: restart a session on another node (closed and resumed by its ID in its tab), after `close`
    /// on `<session>@<node>`, to a node that agreed `restart`. `SessionActRequest` (action `restart`) → `SessionActed`.
    pub const SESSION_RESTART: &str = "link/session_restart";
    /// Node → control plane: move a session on another node to another model, for that session only, after `close` on
    /// `<session>@<node>`, to a node that agreed `set-model`. `SessionActRequest` (action `set_model`) → `SessionActed`.
    pub const SESSION_MODEL: &str = "link/session_model";
    /// Control plane → node (notification): the whole set of this node's sessions paused for usage, replacing the
    /// last; sent when it changes and when the node links. `UsagePaused`.
    pub const USAGE_PAUSED: &str = "link/usage_paused";
    /// Node → control plane (notification): messages held for a paused session were dropped (it ended while paused,
    /// or more than the cap came), so the control plane says so (`usage.dropped`). `UsageDropped`.
    pub const USAGE_DROPPED: &str = "link/usage_dropped";
    /// Node → control plane: set a session's usage tier, or carry a paused one on by hand (`fleetlayer session tier`,
    /// `fleetlayer session unpause`). `SessionTier` → `SessionTiered`.
    pub const SESSION_TIER: &str = "link/session_tier";
    /// Node → control plane: let a session carry on on the overflow account once every other is spent, or stop it
    /// (`fleetlayer session overflow`; sc-12809). `SessionOverflow` → `SessionOverflowed`.
    pub const SESSION_OVERFLOW: &str = "link/session_overflow";
    /// Node → control plane: read the overflow account's daily cap, or change it (`fleetlayer usage cap`; sc-12809).
    /// `OverflowCap` → the cap and each account's last 24 hours (`overflow_cap::shown`).
    pub const OVERFLOW_CAP: &str = "link/overflow_cap";
    pub const NOTIFY: &str = "link/notify";
    pub const ICON: &str = "link/icon";
    /// Control plane → node: close, answer, interrupt or type into one of its sessions for a caller. `SessionActServe` → `SessionActed`.
    pub const SESSION_ACT_SERVE: &str = "link/session_act_serve";
    /// Node → control plane: part of a session's transcript on another node, after `read` on `<session>@<node>`.
    /// `TranscriptRead` → `TranscriptChunk`.
    pub const TRANSCRIPT_READ: &str = "link/transcript_read";
    /// Control plane → node: what became of says the plane sent and heard no answer for (a link that closed mid-say,
    /// sc-10593), by the IDs it gave them. `SayOutcomeAsk` → `SayOutcomes`. Only to a node that agreed `say-outcome`.
    pub const SAY_OUTCOME: &str = "link/say_outcome";
    /// Control plane → node: part of one of its sessions' transcripts, for a caller. `TranscriptServe` →
    /// `TranscriptChunk`.
    pub const TRANSCRIPT_SERVE: &str = "link/transcript_serve";
    /// Node → control plane: start a session that takes over another one's work, after `start` on the new session
    /// (and `read` on the old one, when the caller is someone else). The control plane keeps the note and links old
    /// and new in the fleet. `SessionHandoff` → `HandoffStarted`.
    pub const SESSION_HANDOFF: &str = "link/session_handoff";
    /// Node → control plane: search every transcript on another node for a text. Only hits in sessions the caller
    /// may read without asking come back. `TranscriptSearch` → `TranscriptHits`.
    pub const TRANSCRIPT_SEARCH: &str = "link/transcript_search";
    /// Control plane → node: the fleet's instructions for this node, to write for its harnesses (or, with no text,
    /// to remove what Fleetlayer wrote). Sent when the node connects and whenever they change. `Instructions` →
    /// `{applied: version, harnesses: [..]}`.
    pub const INSTRUCTIONS: &str = "link/instructions";
    /// Node → control plane: the fleet instructions that apply to this node, by part, with the version each last
    /// changed in, for the link's own node. `{}` → `{version, parts: [{part, text, version}]}`.
    pub const INSTRUCTIONS_SHOW: &str = "link/instructions_show";
    /// Node → control plane: a session proposes the whole new text of one part; an admin approves it with Touch ID,
    /// Face ID or their passkey. `InstructionsPropose` → `{proposal, approval, part, base}`.
    pub const INSTRUCTIONS_PROPOSE: &str = "link/instructions_propose";
    /// Control plane → node: one of the person's own instruction files this node is granted (`own_instructions:` in
    /// node.yaml, sc-8682), as it is on disk now. `OwnFileRead` → `OwnFile`.
    pub const OWN_FILE_READ: &str = "link/own_file_read";
    /// Control plane → node: apply an approved change to such a file. The node checks the approver's device
    /// signature itself (keys pinned at its own sign-in service) and that the file is still what the change was made
    /// from. `OwnFileApply` → `{applied: bool, outcome}`.
    pub const OWN_FILE_APPLY: &str = "link/own_file_apply";
    /// Node → control plane: ask the person to approve reading OpenBao's ask-each-time items for one run
    /// (`fleetlayer_secrets::workload::Ask`). A strong request (Touch ID, Face ID or passkey), held once → `{approval}`.
    pub const SECRET_ASK: &str = "link/secret_ask";
    /// Node → control plane: an answer typed in a session's terminal (`forms::TerminalAnswer`, sc-10596) →
    /// `SessionActed`, as a person's answer gets.
    pub const FORM_ANSWER: &str = "link/form_answer";
    /// Control plane → node, a notification: a signed-in person is typing an answer to one of a session's forms
    /// (`forms::FormTyping`, with `session` its tab or ID), no content (sc-12196). The node passes it to the form's
    /// plugin, which holds off withdrawing or replacing that question for a moment unless told to anyway.
    pub const FORM_TYPING: &str = "link/form_typing";
    /// Node → control plane: what the node's owner answered on Needs you to its own sessions, newest first (sc-11953).
    /// `{q?, limit?, before?}` → `{items}`, as `GET /v1/todo/done` answers them; refused on a node no person owns.
    pub const TODO_DONE: &str = "link/todo_done";
    /// Node → control plane: where one of its own secret asks stands. `{approval}` → `{status}`.
    pub const SECRET_ASK_STATUS: &str = "link/secret_ask_status";
    /// Control plane → node: keep this new node token (`TokenRotate`) in place of the one it links with, written whole
    /// to its token file, then answer `{}`. A refusal says it couldn't, and it keeps the old one (sc-8724).
    pub const TOKEN_ROTATE: &str = "link/token_rotate";
    /// Node → control plane, while the node holds a chain invite (`fleetlayer_plane::chain_invite`): its card (name and
    /// public keys) with the invite's ID and its tag under the invite's key (`ChainCard`) → `{}`. The control plane keeps
    /// it for the person's device to find by the invite's ID.
    pub const CHAIN_CARD: &str = "link/chain_card";
    /// Control plane → node: prove a link that adds this node to the chain it was invited to (`ChainNodeProof`) →
    /// `{proof}`. The node checks it against its invite, never against what the plane says, and proves once.
    pub const CHAIN_NODE_PROOF: &str = "link/chain_node_proof";
    /// Node → control plane, from a provisioner (the machines plugin, grant `node.provision`, sc-9206): reserve a node
    /// for a machine, or a join token for one it reserved. Decided by the policy's `provisioners:`. `NodeProvision` →
    /// `NodeProvisioned`.
    pub const NODE_PROVISION: &str = "link/node_provision";
    /// Node → control plane, from a provisioner: a node it provisioned is suspended (its token stops working, its key
    /// stays pinned: a paused machine) or removed. `NodeProvisionEnd` → `{}`.
    pub const NODE_SUSPEND: &str = "link/node_suspend";
    pub const NODE_DEPROVISION: &str = "link/node_deprovision";
    /// Control plane → node: search its transcripts for a caller. `TranscriptSearchServe` → `TranscriptHits`.
    pub const TRANSCRIPT_SEARCH_SERVE: &str = "link/transcript_search_serve";
    /// Node → control plane: search every node's transcripts at once for a caller, counted as one search: the nodes
    /// it may read, each hit filtered, merged best first, the nodes that couldn't answer named.
    /// `TranscriptSearchAll` → `{hits: [{node, …}], missing: [{node, why}], partial?, indexing?}`.
    pub const TRANSCRIPT_SEARCH_ALL: &str = "link/transcript_search_all";
    /// Node → control plane: one handoff, for the session that took the work over, or a caller with `read` on the
    /// session it came from. `HandoffGet` → `Handoff`.
    pub const HANDOFF_GET: &str = "link/handoff_get";
    /// Node → control plane (notification): the tools this node shares, `Tools`, replacing its earlier list. Sent when
    /// it links and when an opt-in changes. Names, descriptions and folder names only: never paths or secrets.
    pub const TOOLS: &str = "link/tools";
    /// Node → control plane: what one of its sessions may use (`fleetlayer me`). `MeRequest` → `Me`. Read-only: it
    /// files no approval request and counts as nobody's first use.
    pub const ME: &str = "link/me";
    /// Node → control plane: ask for a role's window (`fleetlayer role activate`). `RoleActivate` → `RoleActivated`.
    /// Files an approval for the person; the window opens when they approve it.
    pub const ROLE_ACTIVATE: &str = "link/role_activate";
    /// Node → control plane: close a role's window early (`fleetlayer role deactivate`). `RoleDeactivate` →
    /// `RoleActivated`.
    pub const ROLE_DEACTIVATE: &str = "link/role_deactivate";
    /// Node → control plane: the roles with windows and their state (`fleetlayer role list`). `RoleWindowsRequest` →
    /// `RoleWindows`.
    pub const ROLE_WINDOWS: &str = "link/role_windows";
    /// Control plane → node (notification): a window opened or closed. `WindowNotice`. The role's own nodes close its
    /// sessions, remove what was delivered to them and run their hook, then confirm with `link/window_closed`; nodes
    /// that watch the role (`windows:` in their config) run their hooks.
    pub const WINDOW: &str = "link/window";
    /// Node → control plane: a role's node finished closing a window (or says why it couldn't). `WindowClosed` → `{}`.
    pub const WINDOW_CLOSED: &str = "link/window_closed";
    /// Control plane → node (notification), as it stops after `fleetlayer move control`: it now answers at
    /// `Moved.url`. The node checks that address holds `Moved.proof` before sending its token there (never from
    /// `wss://` to `ws://`), links there, and saves it to node.yaml once the move is confirmed; until then, the old
    /// address stays its fallback.
    pub const MOVED: &str = "link/moved";
    /// Node → control plane: the webhook endpoints the caller may `read` (`endpoint:<label>`), without their secrets.
    /// `{caller?}` → `{endpoints}`.
    pub const ENDPOINTS: &str = "link/endpoints";
    /// Node → control plane: show or change one endpoint's reader, filters and templates, as the caller, which needs
    /// `write` on `endpoint:<label>` to change them (`read` to show). `EndpointConfigRequest` → `{endpoint, config}`.
    pub const ENDPOINT_CONFIG: &str = "link/endpoint_config";
    /// Control plane → node: run the parser this node holds for an endpoint on one delivery (`docs/protocol.md`,
    /// "Webhook parsers"). `ParseRequest` → `ParseResult`. Sent only to the node the endpoint's settings name.
    pub const PARSE: &str = "link/parse";
}

/// The endpoint a delivery came to, as a parser sees it: never its URL or secrets.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParseEndpoint {
    pub id: String,
    pub label: String,
    pub channel: String,
}

/// `link/parse`, and what a parser reads on stdin: one delivery.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParseRequest {
    pub endpoint: ParseEndpoint,
    /// Request headers, names in lower case, without `authorization` and `cookie`.
    pub headers: std::collections::BTreeMap<String, String>,
    /// The URL's query parameters.
    pub query: std::collections::BTreeMap<String, String>,
    /// The body: its JSON when it is JSON, else its text.
    pub body: Value,
    /// When the control plane received it (RFC 3339).
    pub received_at: String,
}

/// `link/parse`'s answer: the events the parser printed (none drops the delivery).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ParseResult {
    pub events: Vec<ParsedEvent>,
}

/// One line a parser prints: one event.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ParsedEvent {
    /// One line saying what happened.
    pub summary: String,
    /// What it's about, for `--subject` subscriptions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// `webhook` when not given; letters, digits, `.`, `_` and `-`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Anything a subscriber needs besides the summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<Value>,
    /// Events with the same key on the channel arrive once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat_key: Option<String>,
}

/// Limits on a parser's output.
pub const PARSED_EVENTS_MAX: usize = 50;
pub const PARSED_SUMMARY_MAX: usize = 1000;
pub const PARSED_FIELD_MAX: usize = 200;
pub const PARSED_BODY_MAX: usize = 64 * 1024;
/// Kinds a parser may not use: those the control plane acts on (a `github.workflow_run` ends commit subscriptions) or
/// publishes itself.
pub const PARSED_KINDS_REFUSED: &[&str] = &["github.", "session.", "access.", "fleetlayer."];

impl ParsedEvent {
    /// Why this event can't be published, if it can't.
    pub fn problem(&self) -> Option<String> {
        if self.summary.trim().is_empty() {
            return Some("its summary is empty".into());
        }
        if self.summary.chars().count() > PARSED_SUMMARY_MAX {
            return Some(format!("its summary is longer than {PARSED_SUMMARY_MAX} characters"));
        }
        for (name, v) in [("subject", &self.subject), ("kind", &self.kind), ("repeatKey", &self.repeat_key)] {
            if let Some(v) = v
                && (v.is_empty() || v.chars().count() > PARSED_FIELD_MAX || v.contains(['\n', '\r']))
            {
                return Some(format!("its {name} is empty, longer than {PARSED_FIELD_MAX} characters or not one line"));
            }
        }
        if let Some(k) = &self.kind
            && !k.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            return Some(format!("its kind {k:?} has characters other than letters, digits, '.', '_' and '-'"));
        }
        if let Some(k) = &self.kind
            && let Some(p) = PARSED_KINDS_REFUSED.iter().find(|p| k.starts_with(**p))
        {
            return Some(format!(
                "its kind {k:?} starts with {p}, which the control plane acts on or publishes itself"
            ));
        }
        if let Some(b) = &self.body
            && b.to_string().len() > PARSED_BODY_MAX
        {
            return Some(format!("its body is larger than {PARSED_BODY_MAX} bytes"));
        }
        None
    }
}

/// `link/endpoint_config`: the endpoint (its ID or label) and the change; with no change, the settings are shown.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EndpointConfigRequest {
    pub endpoint: String,
    /// Who asks: `<tab>@<node>` of one of the node's sessions, or `-@<node>`.
    pub caller: String,
    /// `ConfigChange` (the control plane's): `clear`, `reader`, `filters`, `subject`, `summary`, `repeatKey`, `parser`
    /// (the node that holds the endpoint's parser: only the asking node, or `""` to remove it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Hello {
    /// Link 1's version number, from before contracts: still sent, so a control plane from before contracts takes the
    /// hello. `contract` is what counts.
    pub protocol: u32,
    /// The `link` contract's versions and capabilities this node speaks (docs/compatibility.md). A node from before
    /// contracts sends none, and is taken as speaking link `protocol`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<crate::contract::Offer>,
    pub version: String,
    /// The commit the node was built from (`build::commit`), when its build knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    pub machine: String,
    pub user: String,
    /// The node's age X25519 public key (`age1…`), for secrets sealed to it. The control plane keeps the first one it
    /// sees and refuses a different one until the node is enrolled again.
    #[serde(rename = "publicKey")]
    pub public_key: String,
    /// The node's age post-quantum public key (`age1pq1…`, hybrid ML-KEM-768 + X25519), which secrets are sealed to
    /// inside the X25519 layer. Kept the same way: the first one seen, a different one refused.
    #[serde(rename = "pqPublicKey")]
    pub pq_public_key: String,
    /// Roles whose windows this node watches (its config's `windows:`), to run hooks when one opens or closes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<String>,
    /// Its `capacity:` limits (`crate::room`), when node.yaml sets any: the control plane refuses a start, resume or
    /// handoff onto it while it's full. Limits this build doesn't know are dropped (`room::from_wire`).
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::room::from_wire")]
    pub capacity: Option<crate::room::Limits>,
    /// The node's Ed25519 sign key (base64url, 32 bytes), which signs the statements it puts in the audit log
    /// (`method::AUDIT_APPEND`). Kept like `publicKey`: the first one seen, a different one refused.
    #[serde(rename = "signKey", default, skip_serializing_if = "Option::is_none")]
    pub sign_key: Option<String>,
    /// Proof that the node holds `signKey` (sc-10343): its signature over this link's challenge (`method::CHALLENGE`),
    /// `publicKey`, `pqPublicKey` and `signKey` (`fleetlayer_secrets::workload::NodeKey::sign_hello`), base64url. The
    /// age keys are public, so without it a hello proves only the node's token. Required from a node once one of its
    /// hellos carried a proof.
    #[serde(rename = "signKeyProof", default, skip_serializing_if = "Option::is_none")]
    pub sign_key_proof: Option<String>,
    /// The node seals its sessions' names itself (`names: {sealed: true}` in its node.yaml, sc-10086), whatever the
    /// control plane says: the plane records it for good, and refuses rules that name some of its sessions and not
    /// others.
    #[serde(rename = "sealedNames", default, skip_serializing_if = "std::ops::Not::not")]
    pub sealed_names: bool,
    /// It checks rules for single sessions before delivering (sc-10590): its user pinned this plane's root.
    #[serde(rename = "checksSessionRules", default, skip_serializing_if = "std::ops::Not::not")]
    pub checks_session_rules: bool,
    /// The node seals its transcripts (`transcripts: {sealed: true}`, sc-10323): the control plane keeps none of what
    /// people say to its sessions (named_says), since the node names speakers itself (sc-10391). Only ever used to
    /// keep less.
    #[serde(rename = "sealedTranscripts", default, skip_serializing_if = "std::ops::Not::not")]
    pub sealed_transcripts: bool,
}

/// `link/challenge`'s answer: a random string, good for one hello on this link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Challenge {
    pub challenge: String,
}

/// `link/audit_append`: a statement signed by the node's sign key (base64 of the signature followed by its JSON,
/// `fleetlayer_secrets::workload::NodeKey::sign_statement`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditAppend {
    pub statement: String,
    /// The tree size of the last checkpoint the node checked: the receipt then carries a consistency proof from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
}

/// The audit log's receipt for one entry: the entry as the log encoded it (base64), its index, the signed checkpoint
/// of the tree that ends with it, the inclusion proof (base64 hashes) and the log's verifier key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditReceipt {
    pub entry: String,
    pub index: u64,
    pub checkpoint: String,
    pub proof: Vec<String>,
    /// The consistency proof from `AuditAppend::since` to the checkpoint (base64 hashes).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub consistency: Vec<String>,
    pub log_key: String,
}

/// `link/audit_checkpoint`: `since` is the tree size the node last saw; `cosigned`, how many witnesses' cosignatures
/// the witnessed checkpoint it gets back must carry (its quorum; 1 when absent).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditCheckpoint {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cosigned: Option<u64>,
}

/// The most leaves one page of the key log holds (`GET /v1/key-log/leaves`).
pub const MAX_KEY_LEAVES: u64 = 1024;
/// The most admin bindings of the key log's key a reply holds.
pub const MAX_KEY_BINDINGS: usize = 64;

/// `GET /v1/key-log/checkpoint` (sc-9497): a checkpoint of the key transparency log (the latest one at least
/// `cosigned` of its witnesses cosigned, the latest it signed, or the one at `size`, each with every cosignature held;
/// none while nothing fits), the log's key, and every admin's binding of that key (`fleetlayer_plane::key_log::Binding`,
/// as JSON, at most [`MAX_KEY_BINDINGS`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyCheckpoint {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<String>,
    pub log_key: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<Value>,
}

/// One leaf of the key log, as everyone reads it: its record's tag and hash (`fleetlayer_tlog::key_leaf::Opaque`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyLeafWire {
    pub tag: String,
    pub hash: String,
}

/// `GET /v1/key-log/leaves?from=<a>&to=<b>`: leaves `a` to `b - 1` (from 0), exactly `b - a` of them, in order; at most
/// [`MAX_KEY_LEAVES`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyLeaves {
    pub leaves: Vec<KeyLeafWire>,
}

/// The latest signed checkpoint, the consistency proof from `since` to it (base64 hashes, empty without `since`), and
/// the log's verifier key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditCheckpointReply {
    /// None while the log has no signed entry yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<String>,
    pub proof: Vec<String>,
    pub log_key: String,
    /// The largest checkpoint at least `cosigned` of the log's witnesses cosigned, with their cosignatures.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub witnessed: Option<String>,
    /// The consistency proof from `witnessed` to `checkpoint` (base64 hashes).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub witnessed_proof: Vec<String>,
}

/// `link/moved`: the control plane's new link URL (`wss://…/v1/link`), and the proof the new address must hold
/// (`GET <its web address>/v1/move-proof?nonce=<proof>`) before a node sends its token there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Moved {
    pub url: String,
    pub proof: String,
}

/// A node's card under a chain invite (`method::CHAIN_CARD`). `card` is a `fleetlayer_plane::chain::Node`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChainCard {
    pub invite: String,
    pub card: serde_json::Value,
    pub tag: String,
}

/// A link for the node to prove (`method::CHAIN_NODE_PROOF`): the root's versions, the chain's links and the link,
/// each as `fleetlayer_plane` writes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChainNodeProof {
    pub versions: serde_json::Value,
    pub links: serde_json::Value,
    pub link: serde_json::Value,
}

/// A new node token for the node to keep (`method::TOKEN_ROTATE`). Never logged.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenRotate {
    pub token: String,
}

impl std::fmt::Debug for TokenRotate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TokenRotate { token: <hidden> }")
    }
}

/// `POST /v1/nodes/join` with a join token as the bearer: the node's public key, pinned in the same call (sc-8724).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinRequest {
    pub public_key: String,
    /// The answer to a [`JoinChallenge`]: the nonce the control plane sealed to the node's key (the one pinned for a
    /// resumed machine, or the one its join token is bound to), decrypted, which proves the node holds that key
    /// (sc-9206).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<String>,
}

impl std::fmt::Debug for JoinRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JoinRequest")
            .field("public_key", &self.public_key)
            .field("proof", &self.proof.as_ref().map(|_| "<hidden>"))
            .finish()
    }
}

/// The answer to a join (HTTP 409) that presents the key already pinned for a provisioned node without a proof: a
/// nonce sealed to that key (ASCII-armored age), bound to this join token. Decrypt it and join again with `proof`, or
/// the join resets the node's enrolment like any other.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinChallenge {
    pub challenge: String,
}

/// `link/node_provision`: reserve node `name` for a machine of `profile`, citing `call` (the ID of an allowed
/// `link/tool_call` on this provisioner's tool for `create/<profile>`, `resume/<name>` or `wake/<profile>`), or with
/// `joinToken` a join token for a node this provisioner reserved or provisioned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeProvision {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub join_token: bool,
    /// With `join_token`, required: the node key (`age1...`) the provisioner placed on the machine. The token is bound
    /// to it: only a node that proves it holds that key can trade it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_key: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeProvisioned {
    pub node: String,
    /// The owner it was given (`team:<name>`) and who it's shared with (the cited call's caller).
    pub owner: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_by: Option<String>,
    /// Shown once, only with `joinToken`. Never logged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
}

impl std::fmt::Debug for NodeProvisioned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "NodeProvisioned {{ node: {:?}, owner: {:?}, requested_by: {:?}, join_token: {} }}",
            self.node,
            self.owner,
            self.requested_by,
            if self.join_token.is_some() { "<hidden>" } else { "None" }
        )
    }
}

/// `link/node_suspend`, `link/node_deprovision`: one node this provisioner provisioned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeProvisionEnd {
    pub name: String,
}

/// The answer to a join: the node's name and its own token, shown this once. Never logged.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinAnswer {
    pub node: String,
    pub token: String,
}

impl std::fmt::Debug for JoinAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "JoinAnswer {{ node: {:?}, token: <hidden> }}", self.node)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Welcome {
    /// The name the control plane knows this node by (from its token).
    pub node: String,
    /// The control plane seals session names (`sealed_names`, sc-9581): the node seals them from its first session
    /// report on.
    #[serde(default, rename = "sealedNames", skip_serializing_if = "std::ops::Not::not")]
    pub sealed_names: bool,
    /// The control plane's build (sc-10184): its version and its commit (12 hex, when the build knows it). A node that
    /// follows the main channel never updates past its plane's commit, so the plane goes first.
    #[serde(default, rename = "planeVersion", skip_serializing_if = "Option::is_none")]
    pub plane_version: Option<String>,
    #[serde(default, rename = "planeCommit", skip_serializing_if = "Option::is_none")]
    pub plane_commit: Option<String>,
    /// The `link` version and capabilities the two settled on. A control plane from before contracts sends none: the
    /// link is then link 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<crate::contract::Answer>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionsPush {
    pub sessions: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionPush {
    pub session: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionGone {
    pub session_id: String,
    /// Set when the session didn't go away but was renamed or merged into another record (an unnamed `@<pane>`
    /// session that got its harness's ID): the control plane drops the old record without calling it gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renamed_to: Option<String>,
}

/// A message for a session on another node, in parts: the node that delivers it builds the text for its route.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendRequest {
    /// `<name>@<node>`.
    pub to: String,
    /// The same for the same text sent again by the same session to the same session within ten minutes: the target's
    /// node delivers an ID once.
    pub delivery_id: String,
    /// How long the sender still waits, in milliseconds: the control plane and the target's node answer within it,
    /// and a message whose sender has stopped waiting is never handed over (sc-9944).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_ms: Option<u64>,
    pub from: From,
    /// The sender's words only, without the line naming the sender.
    pub text: String,
    /// Why, in one line, when the sender gave a reason (`--why`): access rules can require one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
    /// The sender says the text is outside data; the control plane marks it untrusted (as it does for senders the
    /// policy calls untrusted).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub untrusted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subkind: Option<String>,
    /// Send it even if the session waits on its person: it waits in the session's queue. Otherwise such a message is
    /// refused (`code::BLOCKED`), unless the receiving node is set to queue (`blocked_messages: queue`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub queue: bool,
    /// Held for a session paused for usage, a newer message with the same key replaces an older one (a scheduler
    /// entry's fires).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat_key: Option<String>,
    /// With `sealed_names`: the session's name sealed to the target node (a `session.address` envelope), `to` being
    /// `@<node>`. The control plane asks that node to resolve it ([`method::RESOLVE`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<serde_json::Value>,
    /// The ID of the message from an outside agent this answers (`m_...`, sc-12802): the plane allows the answer by
    /// default only when that message came to the sender within a day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
}

/// [`method::RESOLVE`]: a sealed address, as the sender sealed it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolveRequest {
    pub address: serde_json::Value,
}

/// Deliver to the session `name` names on the receiving node, in parts: that node builds the text for its route
/// ([`crate::ext::delivery_texts`]): a message gets the line naming its sender there, never here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliverRequest {
    pub name: String,
    pub delivery_id: String,
    /// How long the control plane still waits for the answer, in milliseconds ([`SendRequest::deadline_ms`]). None:
    /// the control plane's own delivery timeout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_ms: Option<u64>,
    pub kind: DeliveryKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subkind: Option<String>,
    #[serde(default)]
    pub untrusted: bool,
    pub from: From,
    /// A message's words without the line naming its sender; an event's rendered text.
    pub text: String,
    /// A message's sender says its text is outside data: the receiving node adds the line saying so.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub outside_data: bool,
    /// The access policy says a message's sender reads untrusted input: the receiving node adds the line saying so.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub untrusted_sender: bool,
    /// Deliver it even if the session waits on its person (`SendRequest::queue`; a fired watch, a parent's notice).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub queue: bool,
    /// `SendRequest::repeat_key`; events carry their subscription's (`event:<channel>:<subject>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat_key: Option<String>,
    /// An event's text was framed as outside data by the control plane with this token
    /// ([`crate::ext::frame`]): the node puts the marks in the delivery's `_meta`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outside_token: Option<String>,
    /// The message's sealed address ([`SendRequest::address`]), passed on: the receiving node delivers only if it was
    /// sealed for this message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<serde_json::Value>,
    /// The control plane's own notice to a session paused for usage: the one delivery a usage hold lets through. Only
    /// the control plane sets it, never from anything a sender chose: a subkind is the sender's (sc-10032).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub usage_notice: bool,
    /// A parent's notice that its child finished, when the control plane couldn't read the child's last message (its
    /// node seals its transcripts): the child as `<session ID>@<node>`, for the parent's node to read it itself, as the
    /// parent, and add it to the notice (sc-10441). Only the control plane sets it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_last: Option<String>,
    /// The signed rules for single sessions that decide a message, for the receiving node to check (sc-10590).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_rules: Option<crate::session_rules::Carried>,
}

/// A session paused for usage (`link/usage_paused`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PausedSession {
    pub session_id: String,
    /// When it's expected to carry on (the pool's next reset), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    /// Why, in a line, for the senders of held messages.
    pub why: String,
}

/// `link/usage_dropped`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageDropped {
    pub session_id: String,
    pub count: usize,
    /// Who sent them (their labels), each once.
    pub senders: Vec<String>,
    /// `ended` (the session ended while paused), `cap` (more came than a session keeps) or `failed` (a held message
    /// couldn't be handed over when it carried on).
    pub reason: String,
}

/// `link/usage_paused`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsagePaused {
    pub sessions: Vec<PausedSession>,
}

/// `link/session_tier`: set `tier` (1 pauses first; None: never paused), or with `unpause` carry a paused session on
/// until usage next crosses its threshold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTier {
    /// `<tab>@<node>`, or a tab or session ID on the caller's node.
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<u8>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unpause: bool,
    /// The calling session's name (its tab), `plugin:<name>` for a plugin, or `-` for a shell, on `caller_node`.
    pub caller: String,
    /// The calling session's ID, when the caller is a session its node knows: how the control plane tells a session
    /// acting on itself from another that shares its tab name (sc-9859).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
    /// With `sealed_names`: the session's name sealed to its node, `to` being `@<node>` (as for a message).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<serde_json::Value>,
}

/// What `link/session_tier` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTiered {
    pub node: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<u8>,
    pub paused: bool,
}

/// `link/session_overflow`: `on` lets the session carry on on the overflow account, paid with extra usage, once every
/// other account is spent (`spend` on it, asked of the person by default); off stops it (the session itself, or
/// `close` on it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionOverflow {
    /// `<tab>@<node>`, or a tab or session ID on the caller's node.
    pub to: String,
    pub on: bool,
    /// As [`SessionTier`]'s.
    pub caller: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<serde_json::Value>,
}

/// What `link/session_overflow` did. `all`: every session on its node may use the overflow account anyway
/// (`usage.overflow.sessions: all`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionOverflowed {
    pub node: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    pub on: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all: bool,
}

/// `link/overflow_cap`: with neither `amount` nor `off`, read the overflow account's daily cap. `amount` sets it (per
/// 24 hours, in the account's currency) and `off` removes it. Lowering applies at once; raising it, or turning it off,
/// is `spend` on `overflow-cap:<amount>` (or `:off`), asked of the person by default.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverflowCap {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<f64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    /// As [`SessionTier`]'s.
    pub caller: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
}

/// A session asks for a tool on another node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolOpen {
    pub tool: String,
    /// The node that shares it.
    pub node: String,
    /// The calling session's name (its tab), or `-` for a shell.
    pub caller: String,
    /// The calling session's ID, as its node vouches for it: a browser view finds the session's browser by it, never
    /// by a tab name the session had when it opened the tool (another session may have that name now, sc-10111).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
    /// While names are sealed, when `caller` is the session's ID: its tab sealed to `node`, which names the caller's
    /// tab group after it (sc-10037). The control plane passes it on in [`ToolServe`] unread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolOpened {
    /// Connect to `/v1/stream/<streamId>?side=use` with the node token.
    pub stream_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalOpen {
    /// The session's name (its tab) or ID on `node`.
    pub session: String,
    pub node: String,
    /// The calling session's name, or `-` for a shell.
    pub caller: String,
    /// The calling session's ID, as its node vouches for it: who it is when another session shares its tab (sc-9581).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_session_id: Option<String>,
    pub mode: crate::ext::TerminalMode,
    pub cols: u16,
    pub rows: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
    /// With `sealed_names`: the session's name sealed to `node` (a `session.address` envelope), `session` being empty.
    /// The control plane asks `node` to resolve it ([`method::RESOLVE`]) and goes on with the session ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalServe {
    pub stream_id: String,
    pub session: String,
    pub mode: crate::ext::TerminalMode,
    pub cols: u16,
    pub rows: u16,
    /// `<tab>@<node>` of the caller.
    pub caller: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolServe {
    pub stream_id: String,
    pub tool: String,
    /// `<tab>@<node>` of the caller (`<session ID>@<node>` while names are sealed).
    pub caller: String,
    /// [`ToolOpen::label`], as the caller's node sent it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<Value>,
}

/// `link/plugin_call_serve`: a person's call to plugin `plugin` on the node, from the control plane, which names the
/// person from the connection that asked (a device, a sign-in, a delegate token), never from what they send.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginCallServe {
    /// The plugin's name in the node's node.yaml.
    pub plugin: String,
    /// One of the methods its `people` role lists.
    pub method: String,
    #[serde(default)]
    pub args: serde_json::Value,
    /// `person:<handle>`.
    pub person: String,
}

/// A person takes over a session's browser tab from their device (sc-9817): the node serving the browser connects to
/// `/v1/stream/<streamId>?side=serve` and shows the tab the session's own browser connection (`toolStreamId`) works
/// in, to the device at the other end. The control plane copies what passes unread; the node and the device seal it
/// between them (`fleetlayer_plane::view`), describing the view to each other as this names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserViewServe {
    pub stream_id: String,
    /// The session's open connection to the browser tool, whose tab is shown: the stream ID its `link/tool_serve`
    /// named. A node refuses one it isn't serving, or that isn't a browser.
    pub tool_stream_id: String,
    pub tool: String,
    /// `<tab>@<node>` of the session, as its connection named it.
    pub caller: String,
    /// The person taking over, `person:<handle>`, as the control plane decided it from their device.
    pub person: String,
    /// When the view ends whatever happens (milliseconds since the epoch).
    pub until: i64,
    /// The control plane's tenant the view is in, as the device's answer names it too.
    #[serde(default)]
    pub tenant: String,
    /// The person's ID (`p_…`): the node accepts only a phone the sign-in service pins for them.
    #[serde(default)]
    pub person_id: String,
}

/// The most bytes in one frame of a browser view, either way.
pub const BROWSER_VIEW_FRAME_MAX: usize = 1 << 20;
/// The longest a browser view lasts.
pub const BROWSER_VIEW_FOR_MS: i64 = 15 * 60_000;

/// A session asks to run a command another node shares.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandOpen {
    pub command: String,
    /// The node that shares it.
    pub node: String,
    /// The calling session's name (its tab), or `-` for a shell.
    pub caller: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandServe {
    pub stream_id: String,
    pub command: String,
    /// `<tab>@<node>` of the caller.
    pub caller: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
}

/// One command a node shares, as `link/tools` carries it: its name, what it does and what it takes, never the program
/// it runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CommandInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub params: Vec<ParamInfo>,
    /// The node's own `who:` patterns: both they and the access policy must let a caller in.
    #[serde(default)]
    pub who: Vec<String>,
    /// The longest a run may take, in seconds.
    #[serde(default)]
    pub timeout: u64,
}

/// One parameter of a shared command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ParamInfo {
    pub name: String,
    /// `choice`, `text`, `pattern` or `file`.
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// For a choice: the values it takes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
    /// For a pattern: the regular expression a value must match whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    /// For text: the longest value, in characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_length: Option<usize>,
    /// For a file: the largest, in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
    /// For a file: the extension its name must end with (`.sh`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extension: Option<String>,
    /// The value used when the caller gives none. A parameter without one must be given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
}

/// `link/tool_call`: the node serving a tool stream asks about one call its caller made. The caller and the tool come
/// from the stream (the control plane recorded them when it was opened), never from the asking node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCall {
    pub stream_id: String,
    /// What the call does, each decided as `tool:<tool>/<target>@<node>`: the MCP tool's name, and with argument
    /// rules more parts (`call/tools.google.gmail.send`). Every one must be allowed.
    pub targets: Vec<String>,
    /// A hash of the call's arguments: an approval `for: once` holds for exactly these arguments.
    pub args_hash: String,
    /// What the person sees when asked: the call, scrubbed of delivered secrets and cut short. Never in the audit log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
    /// What the audit log keeps of a shared command's run (`link/command_call`): the program and arguments, files by
    /// name, size and hash, never their contents. The detail can show more (a script whole); a tool call has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit: Option<String>,
    /// While waiting for the person: only look at this approval request (the stream's caller's), deciding and
    /// recording nothing. Answers `pending`, `denied`, or `ready` once approved, when the node asks again in full.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peek: Option<String>,
    /// Put this call to the person whatever the policy allows (the tool's `always_ask:`, such as a 1Password reveal):
    /// a `deny:` rule still refuses it, and an `ask:` rule's hold still applies; without one it's approved once.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub always_ask: bool,
    /// The waiting call's own nonce (sc-12208), made from the OS's random source by whoever waits (one per run, per
    /// gate decision, per `secrets run`) and sent with every ask and peek of that wait: an approval `for: once` is
    /// spent only by a call carrying the nonce its request was filed with. Never logged or shown. A node that sends
    /// none can't redeem an approval `for: once`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiter: Option<String>,
    /// The waiter stopped waiting (its wait ran out, or its caller went away): every request filed with its nonce is
    /// withdrawn, so a later approval grants nothing. Decides nothing else.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub withdraw: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallDecision {
    /// `allowed`, `pending` (waiting for the person: `approval` names the request), `denied`, or for a peek `ready`.
    pub decision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<String>,
    /// One line for the agent and the log.
    pub reason: String,
    /// For an allowed call on a provisioner's tool: the ID the control plane recorded it under, which the provisioner
    /// cites when it asks for a node (`link/node_provision`), so a node exists only for a call the policy allowed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
}

/// One bundle, sealed to each target node's key by the publishing node. The control plane relays each copy and keeps
/// none of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPublishSealed {
    pub bundle: String,
    pub version: u64,
    pub copies: Vec<SealedCopy>,
    /// A probe: each copy holds only a challenge proving the target holds its post-quantum key, checked by access
    /// control as the bundle itself is, never applied; an offline target's bundle stays owed, so it's probed again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub probe: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedCopy {
    pub node: String,
    /// An ASCII-armored age file holding the items as JSON, readable only with that node's key.
    pub sealed: String,
}

pub use crate::sealed_say::*;
pub use crate::secret_put::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncDeliver {
    pub bundle: String,
    pub version: u64,
    /// The publishing node.
    pub from: String,
    pub sealed: String,
    /// A probe (`SyncPublishSealed::probe`): answered with `{proof}`, not applied.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub probe: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetResult {
    pub target: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The line a fired watch added to this target's delivery ("This was your watch …: it has fired and ended."),
    /// kept so catching up later (`fleetlayer events`) shows it too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<String>,
    /// A probe's answer from the target, passed back as is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<String>,
}

/// A watch: the first event on `channel` (about `subject`, of one of `kinds`) goes to `target`, once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct WatchRequest {
    pub channel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// Event kinds that fire it (`session.idle`); empty: any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<String>,
    /// `<tab>@<node>`: a session of the asking node (the node fills it in from the caller).
    #[serde(default)]
    pub target: String,
    /// What the watcher wants it for, shown when it fires or ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// How long it lasts, in seconds (default a day, at most 30 days).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub for_secs: Option<u64>,
    /// With `sealed_names`, for a `session.status` watch on a session of another node: its name sealed to that node
    /// (a `session.address` envelope), `subject` being `@<node>`. The control plane asks that node to resolve it
    /// ([`method::RESOLVE`]) and keeps the watch on the session's ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventDeliverRequest {
    /// The plugin's name, without `plugin:`.
    pub plugin: String,
    #[serde(flatten)]
    pub delivery: crate::ext::EventDelivery,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventsRequest {
    /// `<tab>@<node>`: a session of the asking node.
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    /// Every event sent to it, delivered or not, not only the missed ones.
    #[serde(default)]
    pub all: bool,
    /// Leave them unread.
    #[serde(default)]
    pub peek: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishResult {
    /// The event's dedupe key was seen before, so it went nowhere.
    pub duplicate: bool,
    pub deliveries: Vec<TargetResult>,
}

/// `link/access_check` and `_fleetlayer.dev/access/check`: a service asking whether someone may do something
/// (`docs/sso.md`, "How a service asks").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AccessCheck {
    /// The tenant that owns what's asked about: its ID or its slug (the sign-in's `fleetlayer.dev/tenant`). Empty: the
    /// asking node's own tenant (the egress plugin asking about `host:…`).
    #[serde(default)]
    pub tenant: String,
    /// `person:<handle>`, a person's ID (the sign-in's `sub`), or an agent (`<tab>@<node>`).
    pub who: String,
    /// A verb (`read`, `write`, `sign_in`, `admin`...).
    pub can: String,
    /// `service:<name>[/<owner>/…]`, `page:<space>/<path>`, `app:<space>/<name>` or `host:<name>[:<port>]`.
    pub to: String,
    /// The asker's one-line reason, recorded with the decision (and needed where a `justify:` rule applies): an agent
    /// asking the egress plugin for a host says why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// Only look: never file an approval request (an approved one in use is renewed). A node asks about an agent on
    /// another node (`-@<other>`, `<tab>@<other>`) only this way; requests are filed only in a node's own name.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub peek: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AccessDecision {
    pub allowed: bool,
    /// The rules behind it.
    pub rules: Vec<String>,
    /// One line for a person to read.
    pub reason: String,
    /// Waiting for the person: the approval request's ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<String>,
    /// The person refused it: the approval request's ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    /// A `peek` found it needs the person and nobody has asked yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub not_asked: bool,
}

/// `link/pages_open`: a session asks to push a page into a space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PagesOpen {
    pub space: String,
    /// The page's short name (`signing-flow-qa`); its folder is `<date>-<name>`.
    pub name: String,
    /// The calling session's name (its tab), or `-` for a shell.
    pub caller: String,
    /// A new dated folder even when one with this name exists.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub new: bool,
    /// The pushing machine's date (`YYYY-MM-DD`), for a new folder's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
}

/// `link/interview_reply` and `link/interview_note`: what an interviewer's session says, named by its session ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InterviewSay {
    pub session_id: String,
    pub text: String,
    /// A reply's recipient, one of the guest's agents (`<tab>@<node>@<peer>` as its messages name it); the one that
    /// wrote last when not given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
}

/// `link/interview_end`: which interview is over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InterviewEnd {
    pub tab: String,
    /// Its Claude session ID, when the control plane recorded one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

/// What an ended interview left: its transcript (base64 JSONL, the last [`INTERVIEW_TRANSCRIPT_MAX`] bytes when longer).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InterviewEnded {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<String>,
    /// The transcript's whole size, in bytes.
    pub size: u64,
    /// Whether only its end came back.
    pub cut: bool,
}

/// The most of an interview's transcript the control plane keeps.
pub const INTERVIEW_TRANSCRIPT_MAX: u64 = 4 * 1024 * 1024;

/// `link/pages_chat`: a session replies in a page's chat (`text`), or reads its history (no `text`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PagesChat {
    pub space: String,
    /// The page's folder (`2026-11-29-signing-qa`).
    pub folder: String,
    /// The calling session's name (its tab), or `-` for a shell.
    pub caller: String,
    /// The reply, Markdown. None reads the history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// With a reply: comments of a review in the page's chat that the reply marks done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done: Option<PagesDone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
}

/// Comments a reply marks done: their numbers in one review round, by default the newest review in the page's chat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PagesDone {
    /// The comments' numbers, from 1, as the review lists them.
    pub comments: Vec<u32>,
    /// The reviewed file, as the review names it; default: the file of the newest review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// The review's round; default: that file's newest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<u32>,
}

/// The most comments one reply marks done.
pub const PAGES_DONE_MAX: usize = 50;

/// `link/share`: a session shares a page or a session (`add`), stops (`remove`), or lists shares (`list`). Decided as the
/// session's `share` on the page, or on the session shared.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareRequest {
    /// `page:<space>/<folder>`, `session:<session id>@<node>`, or a session as `<tab>@<node>` (resolved to its
    /// running session's ID when it's shared). Empty with `list`: every session share on the calling node.
    pub to: String,
    /// `add`, `remove` or `list`.
    pub action: String,
    /// The person's handle, or `team:<name>` for a session (`add`, `remove`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub with: Option<String>,
    /// RFC 3339: when the share ends by itself (`add`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    /// The calling session's name (its tab), or `-` for a shell.
    pub caller: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
    /// A page: they may also ask the page's agent for changes through its chat. A session: the `chat` level, saying
    /// things in it and answering its prompts (permission prompts included) as well as reading it (`add`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chat: bool,
    /// They may also change the page themselves, from the browser (`add`): `write` on it, while the caller may.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub edit: bool,
    /// A session's `read` share also reaches the agents on nodes the grantee owns (`add`). Never with `chat`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub agents: bool,
}

/// `link/pages_chat_serve` (and the plugin's `_fleetlayer.dev/pages/chat`): what reaches the pages service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PagesChatServe {
    pub space: String,
    pub folder: String,
    /// `<tab>@<node>` of the caller, as the control plane recorded it.
    pub caller: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done: Option<PagesDone>,
    /// The caller reads outside input (the policy's `untrusted:`): its reply is outside data.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub untrusted: bool,
}

/// The longest chat reply, in bytes.
pub const PAGES_REPLY_MAX: usize = 8000;

/// `link/pages_email`: a session emails a page to its own person (no `to`) or to another person who may read it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PagesEmail {
    pub space: String,
    pub folder: String,
    /// The calling session's name (its tab), or `-` for a shell.
    pub caller: String,
    /// `person:<handle>`; none is the person the calling node belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// A subject in place of the page's title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
}

/// What `link/pages_email` answers: who it went to, and the images that are links instead of inside it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PagesEmailed {
    pub to: String,
    pub queued: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linked: Vec<String>,
}

/// `link/pages_email_serve` (and the plugin's `_fleetlayer.dev/pages/email`): make a page into an email.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PagesEmailServe {
    pub space: String,
    pub folder: String,
    /// `<tab>@<node>` of the caller, as the control plane recorded it.
    pub caller: String,
    /// The caller as the email names it (`qa on build-server`).
    pub sent_by: String,
    /// Where the recipient turns page emails off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
}

/// A page made into an email, by the pages plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PagesEmailRendered {
    pub subject: String,
    pub text: String,
    pub html: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inline: Vec<crate::ext::MailInline>,
    /// Images that are links to the page instead of inside the email, each with why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linked: Vec<String>,
}

/// `link/mail_send_serve`: the node's plugin with the `mailer` role, and the email.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MailSendServe {
    pub plugin: String,
    pub mail: crate::ext::MailSend,
}

/// `link/plane_card`: which of the node's plugins holds the plane's key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaneCard {
    pub plugin: String,
}

/// `link/plane_init`: the signer plugin, and the recovery key's public half (base64url, 32 bytes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaneInit {
    pub plugin: String,
    pub recovery_public: String,
}

/// `link/plane_storage_key`: the signer plugin, the purpose (`push-handles`), and the X25519 public key (base64url)
/// the control plane made for this request, which the key comes sealed to (`{from, key}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaneStorageKey {
    pub plugin: String,
    pub purpose: String,
    pub to: String,
}

/// `link/plane_join`: the signer plugin and the join step to pass it, as is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaneJoin {
    pub plugin: String,
    pub step: serde_json::Value,
}

/// `link/plane_link_proof`: the signer plugin, the peer plane's ID, this end's role (`dialler` or `acceptor`) and the
/// link's transcript (base64url, 32 bytes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaneLinkProof {
    pub plugin: String,
    pub peer: String,
    pub role: String,
    pub transcript: String,
}

/// `link/pages_serve`: the hosting node receives the push on stream `streamId`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PagesServe {
    pub stream_id: String,
    pub space: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub new: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    /// `<tab>@<node>` of the caller.
    pub caller: String,
    /// The caller reads outside input (the policy's `untrusted:`): the page's words are outside data to its chat.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub untrusted: bool,
}

/// Who said a person's message, as the control plane named them in front of it (`From <name> (<via>): `): their
/// `person:<handle>`, the name shown and where they said it from. The session's node keeps it with the message's text
/// and fills a matching `user` item's `speaker` (`{person, name, via?, line}`) when it builds a timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SaySpeaker {
    pub person: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub via: String,
    /// The person's ID (`p_…`), which a sealed say's signer is checked against (sc-10486).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
}

/// What a session start or resume asks for, wherever it runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StartSpec {
    /// The tab's name. Required to start; a resume defaults to the session's old tab, else `resumed <id>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    /// Absolute. Required to start; a resume defaults to where the session worked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// `claude` (default) or `codex`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    /// The first prompt, typed in once the agent takes input. From another node it arrives rendered as a message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Who typed `prompt`, when the control plane named them in front of it, as [`SessionAction::Say`]'s `speaker`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker: Option<SaySpeaker>,
    /// Resume this session ID instead of starting a new one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<String>,
    /// The model, as the harness names it (`opus`, `claude-sonnet-5-5`, `gpt-6`). Default: the harness's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// How hard the model thinks (`low`, `medium`, `high`, `xhigh`, `max`, as the harness accepts). Default: the
    /// harness's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// When the session that starts it (its parent) hears from it. Default: [`Notify::Done`]. Not part of what a
    /// start's approval is bound to: it changes only what the caller is told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<Notify>,
    /// A profile the node builds the session from itself, ignoring its own harness arguments: `interviewer` (a guest
    /// door's interviewer, only on a node with `role: interviewer`, which starts nothing else).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// The session manager plugin that opens its tab (`herdr`, `rex`, `tmux`), by its name in the node's node.yaml.
    /// Default: the node's first session manager that can open sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manager: Option<String>,
    /// One of the node's presets (`presets:` in its node.yaml), by name: its harness, model, effort and arguments.
    /// A harness, model or effort given beside it must be the preset's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// `chat` opens it as a chat rather than in a terminal, with a session manager that can (Orca's chat panel). It
    /// runs on the account the manager picks: a chat takes no account token from the node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<String>,
}

/// When a started session's parent is told about it: once when it's done (finished a turn after working, with no
/// background work left) or gone, also each time it's blocked on a prompt, or never.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Notify {
    #[default]
    Done,
    Blocked,
    Off,
}

impl Notify {
    pub fn as_str(self) -> &'static str {
        match self {
            Notify::Done => "done",
            Notify::Blocked => "blocked",
            Notify::Off => "off",
        }
    }

    pub fn parse(s: &str) -> Option<Notify> {
        match s {
            "done" => Some(Notify::Done),
            "blocked" => Some(Notify::Blocked),
            "off" => Some(Notify::Off),
            _ => None,
        }
    }
}

/// `link/session_parent` (node → control plane, notification): a session this node started or resumed itself, for a
/// caller on this node, so the control plane records who started it (`/v1/fleet`: `parent`) and tells that session
/// when it's done. Starts through the control plane (another node, a plugin, a handoff) are recorded there already.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionParent {
    /// The started session's tab on this node.
    pub tab: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// The calling session's tab, or `-` for a shell.
    pub caller: String,
    /// The calling session's ID: the parent is recorded by it (sc-9581), so a session that later takes its tab isn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_session_id: Option<String>,
    /// `start` or `resume`.
    pub via: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<Notify>,
    /// It started with a first prompt from the caller (which the child may answer, as any message).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub prompted: bool,
}

/// `link/session_moved` (node → control plane, notification): the node's account rotation moved session
/// `session_id` to another account, so the control plane credits the move to the rotation (`session.moved` on
/// `session.status`, sc-12960). It names no actor: the node's own rotation is the only sender.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionMoved {
    pub session_id: String,
}

/// `link/session_start`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStart {
    pub node: String,
    #[serde(flatten)]
    pub spec: StartSpec,
    /// The calling session's name (its tab), `-` for a shell, or `plugin:<name>` for one of the node's plugins.
    pub caller: String,
    /// The calling session's ID, when the caller is a session its node knows: how the control plane tells a session
    /// acting on itself from another that shares its tab name (sc-9859).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
    /// The usage tier (1 to 9) to give it once it's running: part of what an approval of the start says yes to, and set
    /// by the control plane, never afterwards by the caller (sc-9655).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<u8>,
    /// With `sealed_names`: the new session's tab sealed to `node` (a `session.address` envelope tied to this one start),
    /// `spec.tab` being empty. The control plane passes it on in `link/session_serve`; the node answers with the tab
    /// sealed back to the caller's node ([`SessionStarted::sealed_tab`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<serde_json::Value>,
    /// Its first prompt is sealed in `address` (sc-10391): `spec.prompt` is empty, and the plane counts it as the
    /// caller's message all the same (the child may answer it).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub prompt_sealed: bool,
}

/// `link/session_serve`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionServe {
    #[serde(flatten)]
    pub spec: StartSpec,
    /// `<tab>@<node>` of the caller.
    pub caller: String,
    /// The start's sealed tab ([`SessionStart::address`]), passed on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<serde_json::Value>,
    /// The plane's marks for a first prompt sealed in `address`, which it can't frame itself (sc-10391): its caller
    /// reads untrusted input, or is a team's session starting one on a person's own machine (which also counts as
    /// untrusted). The node frames the prompt with them; without them it still names its sender, from the sealed text.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub untrusted: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub team: bool,
}

/// A session that started (or resumed) and takes input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStarted {
    pub node: String,
    pub tab: String,
    pub address: String,
    /// The harness's session ID; null until the agent reports one.
    pub session_id: Option<String>,
    /// The session started, but its first prompt couldn't be typed in, or may not have gone in (its harness didn't
    /// answer in time; with `prompt_delivered` unset): why.
    pub prompt_error: Option<String>,
    /// With a first prompt: whether its turn was seen to start (sc-8854). False with `prompt_error`, or when the text
    /// went in but no turn started in time (it may sit unsent in the input line).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_delivered: Option<bool>,
    /// The usage tier it was given, when its start asked for one (`SessionStart::tier`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<u8>,
    /// It started, but the tier its start asked for couldn't be set: why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier_error: Option<String>,
    /// It started, but runs a different model from the one its start named (Codex runs its default model when it
    /// doesn't know the one named, sc-13300): which, in words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_error: Option<String>,
    /// A start by sealed tab ([`SessionStart::address`]): the tab sealed back to the caller's node, `tab` being empty
    /// and `address` `<session ID>@<node>` (or `@<node>` before the agent reports its ID) on the way. The caller's node
    /// opens it and puts the tab back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed_tab: Option<serde_json::Value>,
}

/// `link/instructions`: the tenant's instructions version and the text composed for this node (`everyone` and the
/// parts whose node pattern matches it), or none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Instructions {
    pub version: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// `link/own_file_read`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnFileRead {
    pub name: String,
}

/// A person's own instruction file as the node that holds it read it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnFile {
    pub name: String,
    /// The file's path on the node, as the person is shown it.
    pub path: String,
    /// Whose file it is (their person ID): only their approval applies a change.
    pub person: String,
    /// The whole text (empty when the file doesn't exist yet).
    pub text: String,
}

/// `link/own_file_apply`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnFileApply {
    pub name: String,
    /// The proposed text, whole.
    pub text: String,
    /// The approval as the control plane holds it (`id, from, verb, to, status, holdMs, createdAt, detail,
    /// decisionKey, decisionSig`): the node trusts none of it until the device's signature over it checks out.
    pub approval: serde_json::Value,
}

/// `link/instructions_propose`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstructionsPropose {
    /// The proposing session (its tab or ID) on the asking node.
    pub caller: String,
    /// `everyone` or `node:<this node>`.
    pub part: String,
    /// The part's whole new text.
    pub text: String,
    /// Why, in the agent's words: shown to the person as such.
    pub why: String,
    /// The version of the part the text was written against (`instructions show`); the current one when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<i64>,
}

/// `link/session_handoff`: start `start` as the session taking over `from`'s work. The node has already put the
/// handoff's instructions (its ID, where the note and the old transcript are) in the first prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionHandoff {
    /// Its ID, made by the node (`h` and 16 hex digits); the control plane refuses one it already has.
    pub id: String,
    /// The session whose work moves: `<tab or session ID>@<node>`, or `@<node>` with `from_address`.
    pub from: String,
    /// With `sealed_names`, for a session on another node than the caller's: its name sealed to its node (a
    /// `session.address` envelope). The control plane resolves it with [`method::RESOLVE`] as `read`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_address: Option<serde_json::Value>,
    /// What the old session (or whoever hands off) says the new one needs to know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// A switch (`fleetlayer session switch`): the old session has closed and the new one takes its tab, its usage
    /// tier and its parent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub switch: bool,
    #[serde(flatten)]
    pub start: SessionStart,
}

/// A handoff whose new session started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffStarted {
    pub handoff: String,
    #[serde(flatten)]
    pub started: SessionStarted,
    /// The old session's subscriptions and watches now the new session's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved: Option<ListenersMoved>,
}

/// What a handoff moved from the old session to the new one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListenersMoved {
    pub subscriptions: u32,
    pub watches: u32,
    /// Those the new session may not hold (`<channel>` or `<channel> <subject>`, and why), left with the old one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept: Vec<String>,
}

/// `link/handoff_get`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffGet {
    pub id: String,
    /// The calling session's name (its tab), or `-` for a shell.
    pub caller: String,
    /// The calling session's ID, when the caller is a session its node knows: how the control plane tells a session
    /// acting on itself from another that shares its tab name (sc-9859).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
}

/// One session's work moved to another: `from` and `to` are `<tab>@<node>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Handoff {
    pub id: String,
    pub from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_session_id: Option<String>,
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// `<name>@<node>` of whoever handed off.
    pub by: String,
    /// RFC 3339.
    pub created_at: String,
}

/// `link/tools`: what a node shares, for `fleetlayer me`. The control plane keeps it in memory only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Tools {
    pub tools: Vec<ToolInfo>,
    /// The commands it shares (`commands:` in node.yaml).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<CommandInfo>,
    /// The harnesses its plugins can start sessions with (`session start --harness <name>`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub harnesses: Vec<HarnessInfo>,
    /// Its presets (`presets:` in node.yaml): named ways to start a session (`session start --preset <name>`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub presets: Vec<PresetInfo>,
    /// A hash of its machine and Unix user (`fleetlayer-host-user/1`), so the control plane can tell two nodes running
    /// as the same user on one machine (a plane signer beside agents) without learning either.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_user: Option<String>,
    /// `role:` in its node.yaml (`interviewer`): the control plane refuses such a node everything but an interviewer's
    /// own methods.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

/// A harness a node can start sessions with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct HarnessInfo {
    pub name: String,
    /// Its sessions run with no terminal (an ACP plugin's agents): reached through Fleetlayer only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_terminal: bool,
    /// A session manager's kind whose program the node didn't find (and node.yaml doesn't name): a start may still
    /// name it, but New Session doesn't offer it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub not_installed: bool,
    /// The models a start may choose for it, as the harness names them (`models:` for it in node.yaml, else
    /// Fleetlayer's list for the harness). Empty: none known, so a model is typed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
}

/// A node's named way to start a session (`presets:` in its node.yaml), as it's offered: its arguments stay on the
/// node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PresetInfo {
    pub name: String,
    pub harness: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// One tool a node shares.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ToolInfo {
    pub name: String,
    /// One line from node.yaml's `description:`, for agents choosing a tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The node's own `allow:` patterns: both they and the access policy must let a caller in.
    #[serde(default)]
    pub allow: Vec<String>,
    /// Why it isn't offered now (off its networks), or None when it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_offered: Option<String>,
    /// For a fleetlayer-shared-folders tool: its folders and what each allows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<FolderInfo>,
    /// It acts as its owner (their signed-in sites, their files): node.yaml's `sensitive:`, on by default for a shared
    /// browser and for shared folders that allow upload or delete. Granting it to someone else's agents takes a strong
    /// approval or a policy rule with `confirm_sensitive: true` (sc-9039).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sensitive: bool,
    /// It's a shared browser (Playwright MCP through the node's bridge): a person may take over a session's tab in it
    /// from their phone (sc-9817).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub browser: bool,
    /// node.yaml's own `warning:` for a sensitive tool; None for Fleetlayer's, which the control plane writes with
    /// the owner's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FolderInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub upload: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub delete: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub trusted: bool,
}

/// `link/me`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeRequest {
    /// The calling session's name (its tab), or `-` for a shell.
    pub caller: String,
}

/// What a session may use, as the control plane sees it now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Me {
    /// `<tab>@<node>`.
    pub address: String,
    /// Its messages are delivered as outside data (the policy's `untrusted:`).
    pub untrusted: bool,
    /// Verbs it must give a reason for (`--why`).
    #[serde(default)]
    pub justify: Vec<String>,
    /// Running sessions on other nodes it may message.
    #[serde(default)]
    pub message: Vec<String>,
    /// Of the running sessions on other nodes it can see, how many it may not message.
    #[serde(default)]
    pub message_refused: usize,
    /// Shared tools it may use or could ask for. Refused ones are left out.
    #[serde(default)]
    pub tools: Vec<MeTool>,
    /// Commands on other nodes it may run, or could ask to (`fleetlayer run`). Refused ones are left out.
    #[serde(default)]
    pub commands: Vec<MeCommand>,
    /// Pages spaces it may push to, or could ask for.
    #[serde(default)]
    pub pages: Vec<MeTarget>,
    /// Nodes it may start or resume sessions on (`fleetlayer session start --on`), decided for a new tab (`start` on `-@<node>`): its own
    /// node is always there (`allowed`), others say `allowed` or `ask`. Refused ones are left out.
    #[serde(default)]
    pub start: Vec<MeTarget>,
    /// Nodes it can see that can't say what they share, one sentence each: `laptop hasn't been online since the control plane started`.
    #[serde(default)]
    pub unknown: Vec<String>,
    /// Its subscriptions: `channel` or `channel (subject)`.
    #[serde(default)]
    pub subscriptions: Vec<String>,
    /// The windowed roles it is one of the agents of, or may ask a window for, and their state.
    #[serde(default)]
    pub windows: Vec<WindowInfo>,
}

/// Ask for a role's window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleActivate {
    pub role: String,
    /// How long: `1h`, `12h`, `1d`.
    #[serde(rename = "for")]
    pub hold: String,
    /// The session or shell asking (`<tab>` or `-`), on the asking node.
    pub caller: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
}

/// Close a role's window early.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleDeactivate {
    pub role: String,
    pub caller: String,
}

/// What became of a request for a window, or a request to close one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RoleActivated {
    pub role: String,
    /// `pending` (waiting for the person), `open` (open already), `closing` (closed early: its nodes are cleaning up)
    /// or `off`.
    pub state: String,
    /// The approval request, while pending.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// When the open window ends (milliseconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends_at: Option<i64>,
    /// One sentence for the person or agent.
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RoleWindowsRequest {
    pub caller: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RoleWindows {
    pub windows: Vec<WindowInfo>,
}

/// A windowed role and its state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct WindowInfo {
    pub role: String,
    /// `open`, `pending` (asked, waiting for the person) or `off`.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends_at: Option<i64>,
    /// The open window's ID (its approval), or the pending request's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The longest window the person may approve (milliseconds).
    pub longest_ms: i64,
    /// The asker is one of the role's agents.
    #[serde(default)]
    pub member: bool,
}

/// A window opened or closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowNotice {
    /// The window's ID (the approval that opened it).
    pub id: String,
    pub role: String,
    pub open: bool,
    /// When it ends, or ended (milliseconds). A node closes the window at this time by itself, linked or not.
    pub ends_at: i64,
    /// The receiving node is one of the role's: it closes the role's sessions, removes what was delivered to it, and
    /// confirms. False for a node that only watches the role.
    pub member: bool,
}

/// A role's node finished closing a window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowClosed {
    pub id: String,
    /// What didn't work (a hook that failed, a session that wouldn't close); None when everything did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// A target and the decision on it, without asking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct MeTarget {
    /// `browser@laptop`, or a pages space's name.
    pub name: String,
    pub node: String,
    /// `allowed`, `ask` (the first use asks the person), `pending` (asked, not answered) or `refused` (the person
    /// said no, within the hour).
    pub state: String,
    /// The approval's or request's ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// Until when an approval holds (milliseconds since 1970).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<i64>,
    /// A sensitive tool of someone else's: only a strong approval (Touch ID, Face ID or passkey) by its owner, named
    /// here in words (`nathan`, `team ops`, `the fleet`, `an admin`), or an admin answers it. An earlier ordinary
    /// approval doesn't count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approver: Option<String>,
    /// With `approver`: the approval covers one connection (`allowed`), or every use asks (`ask`, `pending`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub once: bool,
    /// The node is offline now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub offline: bool,
    /// Where it may start sessions (`me`'s `start`): the harnesses that node can start them with.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub harnesses: Vec<HarnessInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct MeTool {
    #[serde(flatten)]
    pub target: MeTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_offered: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<FolderInfo>,
}

/// A shared command in `fleetlayer me` and `fleetlayer commands`: `name` is `<command>@<node>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct MeCommand {
    #[serde(flatten)]
    pub target: MeTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub params: Vec<ParamInfo>,
    #[serde(default)]
    pub timeout: u64,
}

/// Something done to a running session for a caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum SessionAction {
    /// Close its tab or pane. Refused while its input line holds a draft (text someone typed and hasn't sent),
    /// unless `discardDraft`, and while its last message waits on the person (reason `waiting`), unless `force`.
    Close {
        #[serde(default, rename = "discardDraft", skip_serializing_if = "std::ops::Not::not")]
        discard_draft: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        force: bool,
    },
    /// Answer its blocked prompt `prompt` (the `id` of the session's `meta.prompt`), one answer per question.
    Answer { prompt: String, answers: Vec<crate::ext::PromptAnswer> },
    /// Type a slash command (`/compact`, `/clear`) into it as the person would, only while it's idle at an empty
    /// prompt, and only one its node's `session_commands:` allows.
    Command { command: String },
    /// Move it to another model, for this session only, as the person would in its terminal: `model` is one of its
    /// `capabilities.model.models` (`value`). While it's idle or working, never while a prompt or menu shows or someone
    /// is typing in it. Only from the control plane, for a signed-in person (`POST /v1/sessions/model`), checked as
    /// their `attach`. `done`: `model_set` or `unchanged` (it was on that model), with `model`: the one it uses now.
    SetModel { model: String },
    /// Rename its tab in its session manager (sc-12754), so it becomes `<tab>@<node>`: only from the control plane, for a
    /// signed-in person (`POST /v1/sessions/rename`), checked as their `close` on it and their `start` on the new name.
    /// `tab` passes [`crate::ext::rename_problem`]. `done`: `renamed` or `unchanged`, with `tab` the name it has now.
    Rename { tab: String },
    /// Type `text` into it and submit it, as the person's own input, at an empty prompt: while it's idle, or (Claude
    /// Code) while it works, where Claude Code queues it until it can take it in (`meta.queued`). Only
    /// a signed-in person can say something (the control plane's `POST /v1/sessions/say`, checked as their `attach`):
    /// a node or a service can't ask for it.
    Say {
        text: String,
        /// The message's ID (the device's `messageId`, a page's message ID): what the node keeps with text a say left
        /// in the input box, so a retry of this message finishes or finds it gone, and no other message touches it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        /// Pictures sent with it (at most [`SAY_IMAGES_MAX`]): the node writes each to the session's inbox and pastes
        /// its path after the text, so the session's program attaches it. `text` may be empty when there are some.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<SayImage>,
        /// Files sent with it (at most [`SAY_FILES_MAX`]), any kind: the node writes each, as it came, to the
        /// session's inbox under a name made safe ([`file_name`]) and adds a `File: <path>` line for each after the
        /// text, for the agent to open. Only to a session whose node says it takes them (`capabilities.say.files`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<SayFile>,
        /// Who said it, when the control plane named them in front of `text` (a person on a node they don't own): the
        /// node keeps it to name them on the message's timeline item (`speaker`), inside the seal (sc-10441).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        speaker: Option<SaySpeaker>,
        /// The person's words sealed to this node ([`SignedSay`] in a nested seal, base64), sc-10486: then `text`,
        /// `images` and `files` are empty, the plane hasn't read any of it, and the node opens and checks it and
        /// writes the line naming the speaker itself.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sealed: Option<String>,
    },
    /// Stop its turn the way the person's Esc does: one press of its interrupt key, only while it's working, never
    /// while a prompt, menu or dialog shows (Esc would answer it) or someone is typing in it. A message the session's
    /// harness queued meanwhile is read at once; a message waiting elsewhere (a device, a page) goes once it's idle.
    /// For a signed-in person it's their `attach` (`POST /v1/sessions/interrupt`); for an agent or a service, the
    /// `interrupt` verb, asked for each press by default.
    Interrupt,
    /// Have it read the messages it queued now, the way Claude Code's send-now key does (ctrl+x ctrl+s; ctrl+enter):
    /// running work carries on in the background. Only while it works with a message queued, no prompt or menu
    /// showing and nothing typed. The same verbs as [`SessionAction::Interrupt`].
    SendNow,
    /// Take back what a say left in its input box (typed, not submitted), for the person who gave that message up.
    /// Only from the control plane, for a signed-in person (`POST /v1/sessions/withdraw`), checked as their `attach`.
    /// `done`: `withdrawn`, `gone` (not there any more) or `nothing`. Only the message `id`'s own text is touched.
    Withdraw { id: String },
    /// Empty its input line of whatever is there (text Fleetlayer didn't type, which blocks every say), for the person
    /// who chose to throw it away. Only from the control plane, for a signed-in person (`POST /v1/sessions/clear-input`),
    /// checked as their `attach`. Never while a prompt or menu shows. `done`: `cleared` or `nothing` (it was empty).
    ClearInput,
    /// Press Enter on what a say of message `id` left in its input box (typed, not submitted), for the person who chose
    /// to send it as it is ("Send anyway"): whatever the box holds goes, theirs and anything typed beside it. Only from
    /// the control plane, for a signed-in person (`POST /v1/sessions/send-anyway`), checked as their `attach`. Never
    /// while a prompt or menu shows. `done`: `sent` (with `with`, the other messages that were in the box with it),
    /// `gone` (the box was empty: sent or cleared there) or `nothing` (no say of that message left anything there).
    SendLeft { id: String },
    /// Answer one of the forms a plugin put on it (`meta.forms`: a question its agent asked, `crate::forms`); the
    /// form's plugin takes the first answer to its current version. Only from the control plane, for a signed-in person
    /// (`POST /v1/sessions/form-answer`), checked as their `answer`, with `by` set by the control plane. `done`:
    /// `taken` or `refused`, and `form` says why and who answered first. A session that has ended takes answers too:
    /// its node lists it, ended, while it has forms, and the form's plugin resumes it with the answer.
    FormAnswer {
        #[serde(rename = "formId")]
        form_id: String,
        version: u32,
        answers: Vec<crate::forms::QuestionAnswer>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<crate::forms::AnsweredBy>,
        /// Dismiss the question instead of answering it (`answers` empty).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        dismiss: bool,
    },
    /// Close its agent and resume it by its ID in its tab, once it's idle with nothing typed and no prompt (`now`: even
    /// while it works), telling it `reason` if it was working or had background work. Checked as `close`; answered
    /// at once with `done: restarting`, the restart carried out after (`fleetlayer session restart`).
    Restart {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        now: bool,
        /// How long to wait for its turn to end, in seconds (30 minutes when absent).
        #[serde(default, rename = "idleWithin", skip_serializing_if = "Option::is_none")]
        idle_within: Option<u64>,
    },
}

/// The longest text said in a session, in characters (Unicode scalar values). People get 10,000 in every app
/// ([`SAY_PERSON_MAX`]); the rest leaves room for what a page's chat puts in front (the page, the line, a quote).
pub const SAY_MAX: usize = 12_000;
/// The most characters a person writes in one message, in every app that sends a say (sc-10554).
pub const SAY_PERSON_MAX: usize = 10_000;
/// The most bytes in what's said, whatever its characters.
pub const SAY_MAX_BYTES: usize = 48_000;
/// The most pictures sent with one say.
pub const SAY_IMAGES_MAX: usize = 4;
/// The most bytes in one of them.
pub const SAY_IMAGE_MAX: usize = 5 << 20;
/// The most bytes in all of one say's pictures and files together: as base64 they fit one frame of the link (16 MiB)
/// with room to spare.
pub const SAY_IMAGES_TOTAL_MAX: usize = 8 << 20;
/// The most files sent with one say.
pub const SAY_FILES_MAX: usize = 4;
/// The most bytes in one of them.
pub const SAY_FILE_MAX: usize = 5 << 20;

/// A file sent with what a person says: any kind, kept as it came, never run or opened by Fleetlayer.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SayFile {
    /// What the person's device called it. Only a name made safe from it is ever used ([`file_name`]).
    pub name: String,
    /// The file's bytes, base64.
    pub data: String,
}

impl std::fmt::Debug for SayFile {
    /// Never the bytes.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SayFile({:?}, {} base64 bytes)", self.name, self.data.len())
    }
}

/// The longest name a sent file keeps, in bytes.
pub const FILE_NAME_MAX: usize = 100;

/// A file's name made safe to keep and to show in a line of text, or None when nothing of it is left: only its last
/// part (after any `/` or `\`), letters and digits of any script and `. _ - ( ) + , ` and spaces kept, every other
/// character `_`, spaces collapsed, no dot or space at either end (no hidden files, no `..`), at most
/// [`FILE_NAME_MAX`] bytes with its extension kept.
pub fn file_name(name: &str) -> Option<String> {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let mut out = String::new();
    for c in last.chars() {
        let c = if (c.is_alphanumeric() && !crate::plain::is_hidden(c))
            || matches!(c, '.' | '_' | '-' | '(' | ')' | '+' | ',')
        {
            c
        } else if c == ' ' {
            ' '
        } else {
            '_'
        };
        if c == ' ' && out.ends_with(' ') {
            continue;
        }
        out.push(c);
    }
    let out = out.trim_matches(['.', ' ']);
    if out.is_empty() || out.chars().all(|c| c == '_') {
        return None;
    }
    if out.len() <= FILE_NAME_MAX {
        return Some(out.to_string());
    }
    // Too long: cut the stem, keep an extension of up to 10 bytes.
    let ext = out.rfind('.').map(|i| &out[i..]).filter(|e| e.len() <= 10).unwrap_or("");
    let mut stem = &out[..out.len() - ext.len()];
    let mut cut = FILE_NAME_MAX - ext.len();
    while !stem.is_char_boundary(cut.min(stem.len())) {
        cut -= 1;
    }
    stem = stem[..cut.min(stem.len())].trim_end_matches(['.', ' ']);
    Some(format!("{stem}{ext}"))
}

/// A picture sent with what a person says. Only PNG and JPEG, told by the first bytes ([`image_type`]). The control
/// plane sets `media_type` to what it found (`image/png`, `image/jpeg`); the node still decides by the bytes alone.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SayImage {
    pub media_type: String,
    /// The image's bytes, base64.
    pub data: String,
}

impl std::fmt::Debug for SayImage {
    /// Never the bytes: a logged action would carry megabytes.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SayImage({}, {} base64 bytes)", self.media_type, self.data.len())
    }
}

/// [`sayable`], for a say with `images` pictures: with at least one, the text may be empty.
pub fn sayable_with(text: &str, images: usize) -> Result<String, String> {
    if images > 0 && text.trim().is_empty() {
        return Ok(String::new());
    }
    sayable(text)
}
/// The most lines in it.
pub const SAY_LINES_MAX: usize = 400;

/// What a person says in a session, made fit to type, or why it can't be said. The control plane checks it before
/// asking a node, and the node checks it again before typing.
///
/// Line ends become `\n` and a tab becomes four spaces (a tab key completes a word in an agent's input). It's 1 to
/// [`SAY_MAX`] characters ([`SAY_MAX_BYTES`] bytes) in at most [`SAY_LINES_MAX`] lines, with no other control characters (an escape sequence could
/// end the paste it's typed in), and none of the characters that reorder or hide text (bidirectional overrides and
/// isolates, tags). No line starts with `/` or `!`, even after spaces or characters that don't show: a line that
/// reached the prompt on its own, in a program that takes a pasted newline as Enter, would be a command or a shell
/// line.
pub fn sayable(text: &str) -> Result<String, String> {
    let text = text.replace("\r\n", "\n").replace(['\r', '\u{2028}', '\u{2029}'], "\n").replace('\t', "    ");
    let text = text.lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
    let text = text.trim_matches('\n').trim_start();
    if text.is_empty()
        || text.len() > SAY_MAX_BYTES
        || text.chars().count() > SAY_MAX
        || text.lines().count() > SAY_LINES_MAX
    {
        return Err(format!("say 1 to {SAY_MAX} characters in at most {SAY_LINES_MAX} lines"));
    }
    if text.chars().any(|c| c.is_control() && c != '\n') {
        return Err("what's said can't hold control characters".to_string());
    }
    if text.chars().any(|c| matches!(c as u32, 0x202A..=0x202E | 0x2066..=0x2069 | 0xE0000..=0xE007F)) {
        return Err("what's said can't hold characters that reorder or hide text".to_string());
    }
    let unseen = |c: char| c.is_whitespace() || crate::plain::is_hidden(c);
    if text.lines().any(|l| l.trim_start_matches(unseen).starts_with(['/', '!', '\u{FF0F}', '\u{FF01}'])) {
        return Err("no line of what's said can start with / or ! (a command or a shell line)".to_string());
    }
    Ok(text.to_string())
}

/// `link/session_close`, `link/session_answer`, `link/session_command`, `link/session_interrupt` and
/// `link/session_send_now`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionActRequest {
    pub node: String,
    /// Its tab or session ID on `node`.
    pub session: String,
    #[serde(flatten)]
    pub action: SessionAction,
    /// The calling session's name (its tab), `plugin:<name>` for a plugin, or `-` for a shell.
    pub caller: String,
    /// The calling session's ID, as its node vouches for it: who it is when another session shares its tab (sc-9581).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
    /// With `sealed_names`: the session's name sealed to `node` (a `session.address` envelope), `session` being empty.
    /// The control plane asks `node` to resolve it ([`method::RESOLVE`]) and goes on with the session ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<serde_json::Value>,
}

/// `link/session_act_serve`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionActServe {
    pub session: String,
    #[serde(flatten)]
    pub action: SessionAction,
    /// `<name>@<node>` of the caller.
    pub caller: String,
}

/// What was closed or answered.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionActed {
    pub node: String,
    pub session_id: String,
    pub tab: Option<String>,
    /// `closed`, `answered`, `typed`; for a say `said`, `queued` (in the agent's queue) or `steered` (taken into the
    /// running turn through the agent's own API).
    pub done: String,
    /// A withdraw that took a message back out of the queue (`unqueued`): its text, for the person to edit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// The same person's other queued messages, taken out with it, that weren't typed back in: theirs to send again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub others: Vec<HandedBack>,
    /// Ones typed back in but left in the input box, Enter not pressed (a prompt showed): sent from there or withdrawn.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<HandedBack>,
    /// Ones whose Enter was pressed with no answer: they may be queued again or not.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknown: Vec<HandedBack>,
    /// A withdraw of a message that waited in the input box with others (an edit left them there): their message IDs,
    /// whose outcome is the same `done` (`withdrawn` or `gone`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub with: Vec<String>,
    /// A say of a new message while an earlier one waited in the input box, still exactly as typed: Enter went in on
    /// the earlier one first, so they arrive in order. Their message IDs: sent now.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sent_first: Vec<String>,
    /// Something the person should know about what was done: a closed session that a subscription starts again when
    /// an event comes, and how to stop that. Show it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// A form's answer (`FormAnswer`): what its plugin decided.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form: Option<crate::forms::FormAnswered>,
    /// A model change (`SetModel`): the model the session uses now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<crate::ext::SessionModel>,
}

/// `link/say_outcome`: the says to ask about, each by the ID the plane gave it in its `say` (`<person>/<messageId>`)
/// and when the plane sent it (milliseconds since the epoch, the plane's clock).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SayOutcomeAsk {
    pub says: Vec<SayAsked>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SayAsked {
    pub id: String,
    pub sent_at: i64,
}

/// What the node knows of each say asked about, in the same order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SayOutcomes {
    pub says: Vec<SayOutcome>,
}

/// One say's outcome. `state`: `done` (the say ran to its end: `acted` is its answer, or `error` its refusal, as the
/// plane would have heard them), `none` (the node never got it: nothing was typed, so it may be sent again),
/// `pending` (it's being typed now) or `unknown` (it began and was cut off, or it's older than what the node keeps).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SayOutcome {
    pub id: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acted: Option<SessionActed>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<crate::rpc::RpcError>,
}

/// One of a person's messages handed back to them: the ID their device gave it, and its text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandedBack {
    pub message_id: String,
    pub text: String,
}

/// Which part of a transcript to read: from byte `offset`, or the last `tail` bytes (starting at a line; when no whole
/// line starts inside them, the last whole line), ending at byte `before` (the end of the file when absent), at most
/// `max` bytes (capped at [`TRANSCRIPT_CHUNK_MAX`]). Neither offset nor tail: from the start. A forward read returns
/// the first lines that fit; a tail returns the newest. Only whole lines come back. A line longer than `line_max` (or
/// than `max`) comes back cut, with a marker, never dropped: see [`TRANSCRIPT_CUT_KEY`]. With `types`, only lines of
/// those kinds come back (the line's top-level `type`, or `tool_result` for a user line carrying tool results); the
/// rest are passed over and `next` moves past them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptRange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tail: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_max: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub types: Option<Vec<String>>,
    /// One of the session's subagents' transcripts instead of its own (Claude Code's `agent-<id>.jsonl`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Reading forward: at most this many lines (1 reads one record).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<u64>,
    /// The lines as timeline items instead ([`TRANSCRIPT_TIMELINE`]): one shape for every harness. `types`, `lineMax`
    /// and cutting don't apply; `kinds` does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline: Option<bool>,
    /// With `timeline`: only items of these kinds (`user`, `peer`, `assistant`, `thought`, `tool`, `result`,
    /// `notice`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kinds: Option<Vec<String>>,
    /// No transcript: the session's subagents instead ([`TRANSCRIPT_SUBAGENTS`]). Nothing else in the range applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagents: Option<bool>,
    /// No transcript: an image the transcript shows instead ([`TRANSCRIPT_IMAGE`]). `offset` and `max` are then
    /// bytes of the image; `agent_id` says whose transcript names it. Nothing else in the range applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<ImageAsk>,
    /// A fresh random value the reader makes for this one request (sc-10323 step 2): a node that seals its transcripts
    /// (`transcripts: {sealed: true}`) seals the answer to the reader for this nonce and this range, so the control
    /// plane can't replay an old page or swap pages between requests. One that seals refuses a read without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
}

/// An image a transcript shows: an assistant message in the record at `at` has a line that is only
/// `![caption](path)`. The node reads that record itself and refuses a path it doesn't name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageAsk {
    /// The record's byte offset: the part of the item's `id` before the dot.
    pub at: u64,
    /// The path as the line gives it: absolute, or under `~/`.
    pub path: String,
}

/// The start of the `format` of a chunk read with `image`, followed by the image's type as its first bytes say
/// (`fleetlayer-image/png`, `/jpeg`, `/gif`, `/webp`): `data` is the image's bytes from `offset`, `size` its whole
/// length and `next` where the following read starts.
pub const TRANSCRIPT_IMAGE: &str = "fleetlayer-image/";

/// The most of an image one read returns, and the longest image shown at all.
pub const IMAGE_CHUNK_MAX: u64 = 1 << 20;
pub const IMAGE_MAX: u64 = 20 << 20;

/// The image line a message shows, when `line` is one: `![caption](path)` and nothing else, the path absolute or
/// under `~/`. Returns the path.
pub fn image_line(line: &str) -> Option<&str> {
    let rest = line.trim().strip_prefix("![")?;
    let (caption, rest) = rest.split_once("](")?;
    let path = rest.strip_suffix(')')?;
    let plain = |s: &str| !s.chars().any(|c| c.is_control() || crate::plain::is_hidden(c));
    let ok = plain(caption)
        && !caption.contains(['[', ']'])
        && plain(path)
        && (path.starts_with('/') || path.starts_with("~/"))
        && !path.contains([')', '('])
        && path.len() <= 4096;
    ok.then_some(path)
}

/// The paths of the images a message shows, in order: its lines that are [`image_line`]s, outside code fences
/// (a fence is a line that starts with three backticks, after any spaces). The app draws exactly these.
pub fn image_lines(text: &str) -> Vec<&str> {
    let mut fenced = false;
    let mut paths = vec![];
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        } else if !fenced && let Some(path) = image_line(line) {
            paths.push(path);
        }
    }
    paths
}

/// An image's type by its first bytes: `png`, `jpeg`, `gif` or `webp`. Nothing else is an image here (never SVG,
/// which is a program a viewer runs).
pub fn image_type(head: &[u8]) -> Option<&'static str> {
    match head {
        [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, ..] => Some("png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("jpeg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("webp"),
        _ => None,
    }
}

/// The `format` of a chunk read with `subagents`: `data` is one subagent a line (`crate::ext::Subagent`), in no
/// order.
pub const TRANSCRIPT_SUBAGENTS: &str = "fleetlayer-subagents";

/// The `format` of a chunk read with `timeline`: `data` is one item a line, `{id, kind, at?, text?, cut?, from?,
/// tool?: {id?, name?, summary?}, error?, images?}`. An item's `id` is `<its record's byte offset>.<its place in the
/// record>`, stable while the transcript only grows.
pub const TRANSCRIPT_TIMELINE: &str = "fleetlayer-timeline";

/// The most a transcript read returns at once.
pub const TRANSCRIPT_CHUNK_MAX: u64 = 1 << 20;

/// The most of a transcript one tail read looks through (the newest lines in it that fit come back).
pub const TRANSCRIPT_TAIL_MAX: u64 = 256 << 20;

/// A line cut to fit carries this top-level key: `{"bytes": <its length in the file>}`. A JSON line keeps its shape,
/// with its longest strings cut short and ending `…[cut: 1.4 MB]`; a line too big to parse, or that can't be made
/// small enough that way, becomes `{"type": <its type, when found>, "_fleetlayerCut": {"bytes": …, "head": <its
/// first bytes as text>}}`.
pub const TRANSCRIPT_CUT_KEY: &str = "_fleetlayerCut";

/// `link/transcript_read`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptRead {
    pub node: String,
    /// Its tab or session ID on `node`.
    pub session: String,
    #[serde(flatten)]
    pub range: TranscriptRange,
    /// The calling session's name (its tab), `plugin:<name>` for a plugin, or `-` for a shell.
    pub caller: String,
    /// The calling session's ID, as its node vouches for it: who it is when another session shares its tab (sc-9581).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
    /// With `sealed_names`: the session's name sealed to `node` (a `session.address` envelope), `session` being empty.
    /// The control plane asks `node` to resolve it ([`method::RESOLVE`]) and goes on with the session ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<serde_json::Value>,
    /// A plugin reading for a signed-in person (the dashboard, sc-10439): their ID (`p_…`). The control plane decides
    /// it as that person's `read`, and only for a plugin its policy names in `act_for_people`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub for_person: Option<String>,
}

/// `link/transcript_serve`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptServe {
    pub session: String,
    #[serde(flatten)]
    pub range: TranscriptRange,
    /// `<name>@<node>` of the caller, or `person:<handle>` for a person reading through the control plane.
    pub caller: String,
    /// For a person: who they are, as the control plane knows them, so the session's node can hold the read to its
    /// own readers by ownership (sc-10323).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader: Option<TranscriptReader>,
    /// The read goes through a share of this session the control plane holds.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
    /// A person read through a delegate token (the dashboard before sc-10439): a node that seals refuses it, since only
    /// the dashboard's own node can open what it seals.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub delegate: bool,
}

/// The person a transcript is read for ([`TranscriptServe::reader`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptReader {
    /// Their person ID (`p_…`), as the sign-in service records a node's owner.
    pub person_id: String,
}

/// Part of a transcript: `data` (base64) is the lines from `offset`, with every secret delivered to the serving node
/// redacted; `next` is where the following read starts (redaction, cut lines and skipped ones change the length, so it
/// isn't `offset` plus the data's); `size` is the whole file's size now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptChunk {
    pub session_id: String,
    /// The harness's transcript format: `claude-jsonl`.
    pub format: String,
    pub size: u64,
    pub offset: u64,
    pub next: u64,
    pub data: String,
    /// How many of the lines in `data` were cut to fit.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cut: u64,
    /// How many lines between `offset` and `next` were passed over by `types`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub skipped: u64,
    /// With `timeline`: which transcript this is, from its first line. A reader that kept items from another epoch
    /// drops them (the file was replaced), since their IDs no longer mean the same records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<String>,
    /// From a node that seals its transcripts: the whole answer, sealed to its reader (a sealed envelope, kind
    /// `transcript.page`, docs/envelopes.md). Outside it only `sessionId` and `format` are filled in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed: Option<serde_json::Value>,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

#[cfg(test)]
mod file_name_tests {
    use super::file_name;

    /// Only a sent file's last part, nothing that names a path, a hidden file or reorders text, kept under the limit.
    #[test]
    fn a_sent_files_name_is_made_safe() {
        assert_eq!(file_name("report.pdf").as_deref(), Some("report.pdf"));
        assert_eq!(file_name("../../etc/passwd").as_deref(), Some("passwd"));
        assert_eq!(file_name("C:\\Users\\sam\\notes v2.txt").as_deref(), Some("notes v2.txt"));
        assert_eq!(file_name(".bashrc").as_deref(), Some("bashrc"));
        assert_eq!(file_name("a\nb\u{202E}c$(rm).sh").as_deref(), Some("a_b_c_(rm).sh"));
        assert_eq!(file_name("Grüße  über.md").as_deref(), Some("Grüße über.md"));
        assert_eq!(file_name(".."), None);
        assert_eq!(file_name("dir/"), None);
        assert_eq!(file_name("$$$"), None);
        let long = format!("{}.tar.gz", "é".repeat(80));
        let kept = file_name(&long).unwrap();
        assert!(kept.len() <= super::FILE_NAME_MAX && kept.ends_with(".gz"), "{kept}");
    }
}
