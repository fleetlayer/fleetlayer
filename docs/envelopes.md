# Sealed envelopes

Sealing is end-to-end encryption: a sealed envelope carries something a control plane passes along and stores but mustn't read: a summary, a session's
name, a webhook body. Its sender signs it and seals it to each reader's own key, so only those readers can open it,
and each of them can tell who sent it and that nobody changed it on the way. A control plane run for you by someone else sees
who sent an envelope and how many readers it has, never what's inside.

This page describes the format and the keys. Three payloads use it so far, each off until you turn it on: session
summaries, with [`sealed_summaries`](plugins/summaries.md#sealed-summaries) in control.yaml (which a node can also turn
on from its own node.yaml), the names of the sessions messages go to, with [`sealed_names`](#sealed-session-names),
and [transcripts](#sealed-transcripts), from each node's node.yaml.

## What the control plane sees, and what's inside

- **Outside:** the kind of payload, the sender's signing key ID, the readers' key IDs, the reader set's hash (its
  *epoch*) and the sealed file. Enough to route it and to drop copies sealed to an old set of readers.
- **Inside:** the same fields, where it belongs (a session, a hook endpoint), a sequence number, the time and the
  payload, signed by the sender. The list of readers is inside the signature, so a reader can't pass it on to someone
  else as if the sender had sent it there, and a reader compares the outside with the inside, so the control plane can't
  relabel it.
- **The sealed file** is an [age](https://age-encryption.org) file with one post-quantum recipient per reader
  (`mlkem768x25519`, ML-KEM-768 combined with X25519). Nothing new is sealed with X25519 alone. One envelope goes to
  at most 64 readers and carries at most 4 MiB.

## Whose keys

Signing keys can't decrypt anything, and a phone's Secure Enclave can't hold a post-quantum key, so every reader has a
separate **sealing key**:

- **A node** has one already (`node-pq.key`, beside its other keys), the one secrets are [sealed to](credentials.md).
- **The command line**, as one of a control plane's admin devices, makes one beside its admin key when you run
  `fleetlayer plane root init` or `recover`, sealed in the same file with the same passphrase.
- **The phone app** makes one on first use and keeps it on that device only (the Keychain on the iPhone, a file
  sealed by the Keystore on Android), and binds it when you ask it to read sealed summaries
  ([summaries](plugins/summaries.md#sealed-summaries)). The Mac app doesn't have one yet. It's a software key: whatever
  can read the app's Keychain items can open envelopes sealed to it.

Each admin device's sealing key is tied to it by a **binding**: the fleet key's ID, the sealing key and the time,
signed by the device's admin key. The control plane stores bindings and serves them, but it can't make one, and a sender seals
only to a key whose binding is signed by an admin listed in the [fleet key](plane-root.md). A node's sealing key is
trusted when the sender has anchored it at the sign-in service, where a person confirmed the node's keys; never just
because the control plane lists the node. A person who isn't an admin gets envelopes about her own machines on the
devices she recorded at the sign-in service herself ([summaries](plugins/summaries.md#sealed-summaries)).

A sealing key belongs to one device: the control plane refuses a binding for a key another device has bound already.

`init` and `recover` publish the command line's binding. If that fails (the control plane was unreachable), publish it again:

```sh
fleetlayer plane root seal-key --url https://fleet.example.com
```

It asks for the device's passphrase, checks this device is still one of the fleet key's admins and sends the binding. A
key file made before sealing keys existed gets one the first time you run it.

## When readers change

The epoch changes whenever the set of readers does: a device removed from the fleet key, a node gone, a sealing key
replaced. New envelopes go only to the new set. Stored payloads aren't sealed again yet: that's for whoever wrote them
(the node that owns the session), since only it has the plaintext, with the control plane then dropping copies sealed to the
old set.

Two checks are the reader's and the sender's, not the control plane's, since the control plane is what they guard against:

- **Replaced sealing keys.** The control plane keeps only a device's newest binding, but a control plane can't be trusted to: a sender
  remembers the newest binding it has seen for each device and refuses an older one.
- **Old envelopes served again.** Each envelope carries the sender's sequence number for its subject. A reader that
  shows the latest of something (a summary, a name) keeps the highest number it has opened and refuses a lower one.

There's no forward secrecy: a reader that has left can still open what was sealed to it while it was a reader, if it
kept a copy. Replacing a sealing key protects what comes after.

## Sealed transcripts

With `transcripts: {sealed: true}` in a node's node.yaml, the node never shows a session's transcript to the control
control plane. Every page it serves (lines, a timeline, a record, a list of subagents, a piece of an image) and every search hit
goes back in an envelope sealed to the one reader that asked, for that one request:

```yaml
transcripts:
  sealed: true
```

A node whose control plane is one it doesn't trust (`control.untrusted`, [What an untrusted control plane can't make
a node do](access-control.md#what-an-untrusted-control-plane-cant-make-a-node-do)) always seals its transcripts, as if
this were set.

- **Who reads it.** A node that asks (`fleetlayer transcript`, the MCP `transcript` tool, a search) gets it sealed to
  the key the serving node anchored for it at the sign-in service, or to its own key when it reads itself. A person
  reading through the control plane (the phone app) gets it sealed to her own devices, as she recorded them
  at the sign-in service; on a machine nobody owns (the admins'), to the admins' devices too. A node whose keys aren't
  anchored there, or a person with no device recorded, is refused, never served in the clear.
- **One request, one page.** The reader puts a fresh `nonce` in each request. The envelope (kind `transcript.page`, or
  `transcript.hit` for a search hit; subject `<node> <nonce>`) holds the page with the range it answers and the names
  its session goes by (its ID, tab and pane), or the hit with the text searched for. The reader checks the sender is
  the node it asked, the nonce and the range or text are its own, the session is the one it asked for, and the session
  and offset match what's outside. So the control plane can't replay an old page, move a page between requests, nodes or
  sessions, or swap hits. A hit that doesn't open is left out; a page that doesn't open is an error.
  Asked for by tab, a page of an earlier session that ran in the same tab still opens: the same machine, its own tab.
- **No clear pages from a sealing node.** Once a node has sent a sealed page or hit that opened, the reader refuses
  one from it in the clear from then on (`sealed-transcripts-seen.json` in its state folder), so the control plane can't answer
  for it in its own words.
- **The phone app opens them.** The person routes pass a sealed page on as `{sessionId, format, sealed}`, and the
  phone app (once it's a reader: its key added at the sign-in service, [summaries](plugins/summaries.md#sealed-summaries))
  opens it with the same checks a node makes. It believes a node's sign key only as the sign-in service vouches for it
  (`workload/node_keys/<tenant>/<node>`, for the tenant the service pins the phone's approver key to), never as the
  control plane lists it; holds the range to the one the control plane builds from its own query; and refuses a clear page from a node
  that sealed one before. A page it can't open says it's sealed to the devices of the machine's owner.
  The sign-in service it asks is the one the control plane named when the phone's approver key was set up, as for sending a
  secret: a control plane that lied then could name a service of its own.
- **Older readers are refused with what to update:** a node or app that sends no nonce, and a read through a share
  (the person it's shared with has no devices this node can seal to yet).
- **The dashboard** reads through its own node ([Reading sealed
  conversations](dashboard.md#reading-sealed-conversations)): its node asks as `plugin:dashboard@<node>` for the
  signed-in person (`forPerson`, their ID), the control plane decides it as that person's `read`, only for a plugin its policy
  names in `act_for_people`, and passes on who it's for (`reader`). The sealing machine holds it to its owner as for a
  person's own read, and seals it to the dashboard's node only when both machines' owners are known at the sign-in
  service and the same (a person, a team, the tenant, or nobody's alike), and on a person's machine only for her.
  Otherwise it says the conversation is sealed to its owner's devices. A read with a delegate token (`delegate` on
  `link/transcript_serve` and `link/transcript_search_serve`) is refused by a machine that seals.
- **What the control plane still sees:** who reads which session and when; each request's range (offsets, tail, kinds and
  types, a subagent's ID, an image's path and record); each page's format and size; a search's text, and of each hit
  its session, subagent, offset, tab and score, how many per session and the envelope's size (it holds hits to the
  searcher's `read` rule by them); and a refusal's words.
- **Who said a message** (`speaker`) comes from the session's node, inside the seal: the control plane tells the node who it
  named with each say and first prompt (sc-10441), and the node fills it in when it builds the timeline. It's named by
  the control plane at the time of the say: the seal protects it from later change, not from the control plane that named it.
- **A parent's notice that its child finished** quotes the child's last message read by the parent's own node, as
  the parent (`childLast` on the delivery), since the control plane can't read it.

## Sealed session names

With `sealed_names: true` in control.yaml, a message to a session on another node no longer tells the control plane which
session it's for by name. The sending node seals the session's name (its tab) to the target node's key alone, and
sends the message to `@<node>` with that sealed address. The control plane can't read the address, so it asks the target node
which session it names (`link/resolve`), and goes on with the session ID it answers: access control, the reply window,
the audit log and delivery all work by `<session id>@<node>`. The sender's name is sealed too: a session sends as its
session ID (its label on the wire is `<id> (<node>)`), with its tab and label in the same sealed address, and the
receiving node shows the message as from them once it has checked the address. Every other request a session makes
of the control plane (session actions, transcript reads and searches, terminals, starts, handoffs, tiers, pages, roles,
endpoints, shared tools) names the caller by its session ID the same way, so the control plane decides and logs callers by
`<session id>@<node>`, and a start's prompt onto another node says it's from that ID. A shared tool is opened the
same way, with the caller's tab sealed beside it to the tool's node (purpose `label`), so the tab group a shared
browser opens for a session still shows its tab; the tool's node uses a label only if the caller's own node sealed it
for that session ID, and while it's fresh like any sealed address, and shows the ID when it has none (a kept
server a session comes back to keeps the name it had). A session whose agent has no session ID yet (a pane
that's still starting) is refused until it has one, rather than named by its tab. The receiving node holds a sealed
sender's name and label to what the control plane holds a clear one to, and keeps only the control plane's own marks after the label.

- **Only the target node reads it.** The address is sealed to the key the sender anchored at the sign-in service for
  that node. A node whose keys aren't anchored there can't be sent to by name while names are sealed: the send is
  refused, never sent in the clear. A node enrolled for workload identity anchors every node the fleet lists whose
  binding at the sign-in service names the keys the control plane lists, checking every ten minutes, so an enrolled node is
  anchored by the others within ten minutes of its binding reaching the sign-in service. Check before turning
  `sealed_names` on: `fleetlayer identity status` lists every
  other node and whether this one anchored it, and `fleetlayer identity status --fleet` shows each node's, from its
  status reading. With `sealed_names` on, the control plane also says at start which nodes have gaps.
- **Subscriptions and fallbacks an admin set by tab** (`fleetlayer admin fallback --trouble lead@laptop`,
  `fleetlayer admin subscribe`) still deliver: the control plane hands the event to that node by the tab it was given, and
  the node finds the session itself. The control plane holds that tab in the clear because an admin gave it, so name the
  session by its ID to keep it out ([events](events.md#events-nobody-hears)).
- **Only the fleet's nodes can ask.** A node resolves only addresses signed by a node it trusts through its own
  anchor, so a control plane can't learn names by sealing guesses and asking. An address more than ten minutes old isn't
  resolved.
- **An address belongs to one message.** It's sealed for the sending session and the delivery's ID, and the
  receiving node checks both, and that it names the session the control plane delivered to, before delivering, so an
  address can't be reused for another message or another session. It's delivered at most once: the node remembers
  the delivery's ID, on disk, for as long as the address could still be accepted (ten minutes, plus a minute for a
  sender's clock running ahead), however many other deliveries arrive meanwhile, while the message is held for a
  paused session, and across a restart. A message it can't record isn't taken, and a node whose record can't be read
  takes none by sealed address until every address it could have held is too old to use. When it already
  remembers as many as it keeps (4,096), it refuses a new one ("try again") rather than forget one early. A start by
  sealed tab is served once in the same way. Until names stop reaching the control plane in the clear
  (session lists, the control plane's own notices), a control plane could still deliver to a session by name without one.
- **The message's words are sealed with its address** (sc-10391): the control plane passes on an empty text and never reads
  them. They're inside the signed envelope, so the control plane can't take them out or swap them for its own: a message whose
  address carries words and that also comes with words in the clear is refused. What the control plane still sees of a
  sealed message: its size (the envelope's), the sender's and the target's session IDs and nodes, the delivery's ID,
  its marks (outside data, untrusted sender, queue, subkind, repeat key), any reason given (`--why`, which access
  rules can require) and when it was sent. A message sealed this way is at most 2 MiB. A start's first prompt is
  sealed the same way, in the start's sealed tab (`promptSealed` on `link/session_start`): the control plane sends the
  session's node its marks (`untrusted`, `team` on `link/session_serve`) and the node frames the prompt with them,
  while the line naming who it's from comes inside the sealed prompt, from the sending node. What the control plane still
  sees of such a start: the caller, the target node, the folder and anything else in the start's settings, the tab
  only where names aren't sealed, the size of the sealed envelope, the marks and that its prompt is sealed. An
  approval of it says "The first message is sealed to <node>: it can't be shown here", and is bound to the sealed
  envelope, prompt and all, so it can't be spent on another sealed start. A message to a connected fleet still crosses in the clear. People's says from the phone, the dashboard
  or a page's chat reach the control plane over HTTPS and are read there in transit unless they come sealed to the
  session's node ([People's messages](#peoples-messages)); a control plane keeps none of them for a node that seals its transcripts (`sealedTranscripts` in its
  hello), since that node names the speakers itself.
- **An offline node** gets the same refusal as without sealed names: the message isn't held for it.
- **A name that matches no session there, or several,** gets that node's refusal, in words that don't repeat the
  name, suggest others or list session IDs, since the control plane passes them on. A sender the policy doesn't let message
  every session on that node gets one refusal for a name that's missing, ambiguous, stopped or denied to it ("may
  message no session by that name"), and a node that may write only to sessions an admin paired it with is held to
  those before anything is asked, so asking teaches nobody more than sending would.
- **A connected fleet's sessions** (`<tab>@<node>@<fleet>`) can't be named by sealed address yet: such a send is
  refused rather than sent in the clear.
- **A bare name** (`review`, with no `@<node>`) still reaches a session on the sender's own node. The control plane can't look
  one up across the fleet any more, so a name no session here has is refused: name its node too.
- **The switch is one-way on each node:** once a node has heard that names are sealed, it seals them from then on, and
  records it in `sealed-names` in its state folder. Deleting that file is how a person turns it back off there.
- **Turned on during an outage:** a request that worked out a session's name in the clear (its tab) isn't sent once
  the node has begun sealing names since, as it does when it links to a control plane restarted with `sealed_names` on: the
  caller is told to try again, and the second try is sealed. The node notes when each request worked out a clear name
  (its caller's, or a session's on another node), and the link checks that before sending, whether the request waited for the link or not, and for a task the request
  handed the name to (a switch that sends it once the session is idle). Notifications held while the link was down, made
  before the node began sealing, are dropped, not sent. A start's report of who started it is worked out again once the
  start is done. From the moment the node begins sealing it seals, even if it can't write the file that records it. A
  node with `names: {sealed: true}` never names a session in the clear. (Checked with a model of the
  link, the welcome and two requests: no clear name reaches a sealing control plane.)
- **Messages dropped from a paused session's hold** are reported to the control plane by count alone, without their senders'
  labels.
- **A node can seal its names itself.** `names: {sealed: true}` in node.yaml seals them from that node's start on,
  whatever the control plane says, so a control plane someone else runs can't keep them readable: the node seals before it links (its
  first report already goes without names), records it in the same file, and holds it for the run even if the file
  can't be written. It covers what that node sends: its session reports, the senders and targets it names, its starts
  and handoffs. Other nodes name its sessions by sealed address only when they seal too, so to keep a whole fleet's
  names from a control plane, set it on every node. The node tells the control plane it seals when it links; the control plane records that
  for good and, from then on, refuses a policy with a rule that names some of that node's sessions and not others
  (and refuses the node's link while the stored policy has one). A rule with a tab on every node (`secret@*`) names
  that node's sessions too. The control plane forgets it when the node links without it (a person deleted its
  `sealed-names` file) or is removed. Sealing on its own, a node can name sessions on another node only once it has
  anchored that node's keys, and it shows no name for another node's session that has no sealed entry (one on a node
  that doesn't seal). A start's folder still goes in the clear (sc-10058), and summaries are a separate switch
  (`summaries: {sealed: true}`): a summary's text can name sessions.
- **Transcript searches** answer with session IDs, not tabs, from a node that seals names: the answer goes back
  through the control plane.
- **A policy that names agents' sessions one by one** keeps its message rules for single sessions: the control plane checks
  each rule's node part and the receiving node its tab part ([Rules for single sessions](#rules-for-single-sessions)).
  Any other rule that names some sessions of a node and not others, on either side (`read` or `start` on
  `review@home`, an `untrusted` or `limits` entry holding one, a rule that also names people), still can't be held:
  the control plane doesn't start with `sealed_names: true` while a tenant's policy has one, `acl apply` and policy
  files refuse one while names are sealed, and a policy stored some other way decides nothing. The refusal lists the
  rules and how to write them instead: by node (`*@home`, `*@build-*`), giving agents that need rules of their own a
  node (their own Unix user) of their own. `children` is fine: the control plane decides it by session ID. Tools
  (`tool:…@node`), shared commands, endpoints, plugins and people aren't sessions and are fine too.

Session actions (close, answer, command, interrupt, send now), tier changes, transcript reads, terminals and watches on
a session's status (`fleetlayer watch --session <tab>@<node>`) name a session on another node the same way, with
its sealed address in place of its name. A status watch named so is kept by the session's ID: it can watch only a session
running when it's set, and fires for that session whatever its tab is called by then. The control plane resolves it before
checking the request, and a caller the policy doesn't let read every session on that node gets one refusal for a name
that's missing or kept from it ("may reach no session by that name").

Starting a session on another node (`fleetlayer session start --on`, a plugin's start, a handoff's new session) seals
the new tab to that node for that one start. The control plane checks the start against the node as a whole, the node checks
the tab is free and serves each sealed start once, and it answers with the session's ID in the clear and its tab
sealed back to the caller's node, which puts it back before showing it. The control plane records who started it, and a
handoff's new session, by its ID, and the node's audit statement for it says `tab (sealed)`. A handoff of a session on
another node names that session by sealed address, checked as `read`, as actions are; a session handing off its own
work is still known by its session ID.

- **Rules that name some sessions of a node and not others** (`review@home`, `worker-*@home`, a group holding one)
  can't be checked against a tab the control plane can't read, so a sealed start onto that node is refused while
  the policy has one (a policy can't have one at all once names are sealed: see above). Rules on `*@<node>` treat its
  sessions alike and keep working, and so do [rules for single sessions](#rules-for-single-sessions), which are about
  messages only.
- **An approval of a sealed start** shows "its tab sealed to that node" and is bound to that one sealed tab (and the
  first prompt sealed in it).
- **The node checks the tab** as the control plane does a clear one (at most 128 characters, no `@`, `:`, control or hidden
  characters), and opens each kind of sealed address only where it belongs: a start's tab can't be resolved or
  delivered to as a message's address, nor the other way round.
- **A handoff's prompt** names the session it takes over, and the session that asked, by session ID while names are
  sealed.

Each node also puts its sessions' names (tab, title, folder and workspace) in its session reports as a **sealed
directory entry** (kind `session.directory`, subject `<node> <session id>`), sealed to the same readers as its
summaries: itself, the nodes it anchored (only those with its owner, once there are several), its owner's own devices
when a person owns it (once she has added them at the sign-in service's `/account/devices`; until then her phone
shows those sessions by their IDs), and the admins' devices on a machine the control plane says is the admins'
([summaries](plugins/summaries.md#sealed-summaries)), and sends none of them in the clear, nor the fields that can carry a name or a folder (the session
manager's open link and resume command). The control plane passes the entry on unread; a node opens it in the fleet it lists
(`fleetlayer fleet`, the MCP `fleet` tool, and plugins such as the dashboard through it), believing an entry only from
the node it names and never an older one after a newer (remembered until that node restarts).

- **A session whose entry doesn't open shows no name**, never one in the clear: a node whose fleet seals names drops
  any clear name from the fleet it lists before opening the entries, so a control plane can't put a name of its choosing
  beside a session. One whose node couldn't seal its entry (no sign key yet) goes with no name at all.
- **The control plane itself, and the phone app that reads the control plane directly, show sessions by their IDs.** The phone app
  opens entries itself once it's a reader (sc-10459), with a node's checks: the sender is the node the session is on,
  by the key the sign-in service vouches for (as for [sealed transcripts](#sealed-transcripts)), the subject that node
  and session, never an older entry after a newer (for the app's run), and no clear name for a session of a node that
  sent it an entry. The control plane passes an entry on to a device only when the device names its sealing key
  (`GET /v1/fleet?reader=<kid>`) and the entry is sealed to it; a device that names none, or isn't a reader of that
  machine's names (another person's machine), shows its sessions by their IDs.
- **Also left out:** the project a session is grouped under (sealed in its entry), and who last spoke to it (its
  turn's and its refused messages' senders). A node learns that the control plane seals names from its welcome, so even its
  first report goes without them. Subscriptions, watches and event reads a session sets on itself, and the starts a
  node records for its own sessions, name it by its session ID. A handoff or switch onto the same node seals its new
  tab too, and a handoff from a session on another node names it in the new session's prompt only as "a session on
  <node>", whose ID `fleetlayer session handoff-note` gives.
- **What the control plane can still see:** each session's ID, node, status and timing, and the terminal pane's address,
  which names nothing. A start's folder goes in the clear (sc-10058).
- **Subscriptions that start their session** (`fleetlayer subscribe --start`) work by session ID: a session that
  subscribes itself is named by its ID, the control plane finds it running by that ID, and resumes it by ID under the tab its
  node knows it by. One its harness can't resume any more starts fresh in a tab named from its ID (`sub-1a2b3c4d`).
  A handoff's new session may read its note from its node in the first minutes, before the control plane knows its ID.
- **Interviews and guests:** an interviewer is recorded by the session ID its start answers with, and the check
  that keeps a privileged agent from talking to another fleet finds the sessions it could read by their IDs.
- **Suggested folders:** the control plane records no folders, so the dashboard's New session page suggests a machine's
  folders from the sessions there that the person may read, as its own node opens their entries.
- **What doesn't work yet with names sealed:** an interviewer whose harness never reports its session ID isn't
  recognised.

### Rules for single sessions

A policy keeps its rules for single sessions with names sealed, for messages (sc-10590). The control plane checks the
part of each rule it can read, its nodes, and the node a message goes to checks the part only it can read, both
sessions' tabs, against the policy an admin signed. So `only: [{who: "worker@build", can: message, to: ["review@home"]}]`
means what it says, though the control plane never learns which session is `worker` or `review`.

**Which rules.** A `deny`, `only` or `allow` rule whose `can` is `message` alone, whose `who`, `except` and `to` name
agents only (`<tab>@<node>` with globs on either side, a session's ID, `*@<node>`, `-@<node>`, `*`, or a group holding
only those), with any `until:` and `why:`. Everything else that names single sessions still stops names being sealed
(above), and the refusal says which: a rule that also names people, teams, owners, `children`, `outside` or anything
that isn't an agent, a rule with other verbs (split it in two: the message part, and the rest by node), `untrusted:`,
`limits:`, `ask:`, `audit:` and roles.

**How a message is decided.**

1. **The control plane, by node.** It decides as always, by session ID, except where such a rule names a tab on a node whose
   names are sealed. There it reads each pattern by its node part, whichever way lets more through where the pattern
   sits: `review@home` in an `allow` rule's `who` or `to`, an `only` rule's `to`, or a `deny` rule's `except` counts as
   every session on home; `worker@build` in a `deny` rule's `who` or `to`, an `only` rule's `who`, or an `allow` rule's
   `except` counts as no session at all. So the control plane refuses only what the policy refuses whatever the tabs turn out
   to be.
2. **Whether an allow rule is needed.** For each tenant whose policy decides the message, the control plane decides again with
   every pattern of an `allow` rule read the other way. If that refuses, only a rule for single sessions lets the
   message through, and it tells the receiving node so (`needsAllow`, per tenant). It also says whether the message is
   a reply within the reply window (`reply`), which lets it past an `only` list; a node takes that word only for a
   message whose sender's node doesn't seal (below).
3. **The receiving node, by tab.** It opens the sealed address, which gives it the target's tab (its own session) and
   the sender's (sealed and signed by the sender's node, which it trusts through its anchor). It refuses the message if
   a `deny` rule names both, or an `only` rule names the sender and not the target (unless it's a reply), and, where
   the control plane says one is needed, unless an `allow` rule names both. A pattern matches a session by its tab or its
   session ID, each as `<name>@<node>`.

Together they give exactly the policy's answer with both tabs in view: the control plane refuses nothing the policy allows,
and the node refuses whatever else the policy refuses. This is checked for every policy of up to two such rules
(each kind, with and without `to` and `except`, by tab, by node, by tab on every node and `*`) under both defaults,
over two nodes and their tabs, every message between them, reply or not, with the real code on both sides.

**Where no node of ours checks, the control plane decides strictly.** The control plane reads each pattern the other way (whichever
way lets less through) and refuses unless the policy allows the message whatever the tabs turn out to be. It does
this for a message to or from a [connected fleet](connected-fleets.md)'s session, for a target node that doesn't say
in its hello that it checks these rules (`checksSessionRules`: an older node, or one whose Unix user pinned no
fleet key), and for a tenant whose policy no admin signed. So a mixed fleet errs towards refusing, never towards letting through.

**The rules reach nodes in the signed policy.** While names are sealed, a tenant's policy holds rules for single
sessions only once an admin has signed it on an admin device of the [fleet key](plane-root.md) ([signed
policy](access-control.md#signed-policy)):

```sh
fleetlayer plane root sign-policy --url https://fleet.example.com --policy policy.yaml   # --tenant <id> on a control plane with several
```

It shows the rules for single sessions it finds (groups written out in full) and signs the whole file as the tenant's
next version. `acl apply` or a policy file with such rules is refused while names are sealed, and the policy before
it keeps deciding. A tenant that has such rules unsigned anyway (names sealed after it was applied, or an upgrade from
when they were signed on their own) keeps working, but those rules grant nothing and refuse whatever they might, and
`/healthz` names the tenant and the command to run until an admin signs its policy. The control plane passes the tenant's newest signed version on with every message the tenant
decides.

A node checks the signature against the fleet key its Unix user pinned (`fleetlayer plane root show --root fr_…`, as
for [sealed summaries](plugins/summaries.md#sealed-summaries)), keeps the newest version it has seen for each tenant
in `policy.json` in its state folder, refuses older versions and another version with a number it has (a fork), takes
the rules for single sessions from the policy text, and checks one message at a time. It never skips a version: when
the control plane sends version 5 to a node that keeps version 3, the node refuses and asks for the versions after 3, and the
control plane sends the message again with version 4, which must follow on from the 3 the node keeps. So a control plane that hid a
version from one admin can't have them sign a fork on an older one and pass it to nodes that saw the hidden one. Each
version between must be signed by an admin in the fleet key version it names, checked against the fleet key's history from
version 1, so a control plane can't slip a key that was never an admin into the history; the fleet key's own versions name the
admins at each one. A removed admin's key could still sign a version dated back into the history; what keeps it
out is whoever signs the next version: `sign-policy` replays every version since the one their device checked, shows
who signed each and in which fleet key version, and warns and asks before signing on top of one whose signer isn't an
admin now ([signed policy](access-control.md#signed-policy)). A node that keeps no version of a tenant's policy yet takes the newest one the control plane sends,
signed by a current admin, without the versions before it: a node's first sight of a policy is the control plane's word on
which version is newest, which the key log below is for. It
checks every message from another node's session, and anything that came by sealed address whatever kind the control plane
calls it, against the rules of every tenant it keeps, whatever the control plane sends with it. So a control plane can't change, drop
or roll back a `deny` or `only` rule once a node has seen it. An `only` rule lets a reply through: the node keeps the
reply window for its own sessions itself (sc-10963). Each time one of its sessions sends by sealed address, it notes
the node it sealed the address to (by that node's key) and the name the session gave, a tab or a session ID, for 24
hours. A message that came by sealed address is a reply when its target sent one to that node and that name, as the
sender's node vouches for its session: never on the control plane's word, nor the sender's node's. A tab the target messaged
that's closed and taken by another session on that node within the 24 hours counts too. A sealed send always names its
node (a bare tab is refused while names are sealed), so the node a reply is noted for is the one the session
chose, never one the control plane picked. For a message whose sender's
node doesn't seal, the control plane's word still counts. A model checks this
with a control plane that attaches any rules it holds or none, two messages at once and a restart
([internals](internals.md#rules-for-single-sessions-the-node-checks-what-the-control-plane-cant-read)).

What a node can't tell yet is whether the version it holds is the newest: a control plane can keep a newer, stricter version
from a node that hasn't seen it, and send it the older one. The [key transparency log](access-control.md#the-key-transparency-log)
settles that: every version the control plane takes is logged in the same transaction, and nodes checking what they're given
against a checkpoint witnesses have signed come next. Versions a control plane took before it logged them have no leaves: a
checker starts at each tenant's first logged version, and a version older than that counts only as history the
first logged one vouches for (by `prev`), never as one the log shows. A version signed by an admin the fleet key has since
dropped is refused by every node, and `/healthz` says so until an admin signs the policy again.

The control plane opens a reply window for a message only once the receiving node has taken it, so a message the node refuses
doesn't let its target answer past its own `only` list.

**Refusals.** The receiving node refuses in the control plane's own words, "<sender> may message no session by that name on
<node>", for a tab that's refused, missing, ambiguous or stopped alike, as soon as the rules it keeps limit that sender
there: at the control plane's question which session the address names as well as at delivery. So a sender learns no more by
asking than by sending. The control plane records the refusal in the audit log and as an `access.denied` event, as refused by
that node's rules for single sessions.

**What the control plane takes on trust, and what it learns.**

- The node takes one fact from the control plane: `needsAllow`, that the rest of the policy doesn't already allow the message.
  The node holds the signed policy but not the control plane's directory (groups, members, teams), so it can't work that out
  itself. So against a control plane that lies, an `allow` rule's tab part holds only as far as the control plane's own decisions do.
  A `deny` or `only` rule's holds against any control plane once the node has seen the rules, for messages by sealed address
  (the node keeps the reply window itself); for a message from a node that doesn't seal, `reply` is the control plane's word
  too.
- A node learns new rules only from the control plane, with a message. Until a node has seen a newer rule, a control plane that
  withholds it can still deliver what only that rule refuses.
- A control plane that doesn't follow the rules can still deliver its own notices and services' messages, which come from no
  session, and see from which messages are refused which session IDs have the tabs the rules name, and nothing about
  any other session. It still reads the policy, the tabs in it included, as it always has. [Blind tags](#blind-tags-next)
  are what will keep those names from it too.
- The control plane's own steps come before the node's: a message the node then refuses may already have asked the person for
  approval, needed a `why`, or counted against a rate limit.
- A rule is checked against a session's tab now and its ID: a tab it had before isn't known to the receiving node, so
  a `deny` written for an old name doesn't follow a renamed session the way it does with clear names.
- Every fleet admin signs for every tenant of the control plane, and a node keeps a tenant's rules after it leaves that
  tenant. `until:` is judged on the receiving node's clock.
- Every node is still the trust boundary for its own sessions: the sender's node says what its session is called, as
  it always has ([who's calling](access-control.md#who-and-what)), and the receiving node enforces rules that protect
  its own sessions.

**Not yet.** Signing from the phone app (its admin key is a fleet admin already), and rules for single sessions on
anything but messages.

### Blind tags (next)

Step two (sc-10590), so the control plane can decide and log these rules exactly without reading a name:

- **A name key per node**, 32 random bytes the node makes and seals to the admins' devices, signed by the node,
  versioned by its hash. The control plane passes it on and never holds it. One key per node means a node removed from the
  fleet never knew the others' keys, and a tag says nothing outside its node.
- **Tags in the policy:** `tag:<hex>@<node>` where the tab was, the hex being HMAC-SHA-256(that node's key, tab),
  written by a command on the admin's device. Only exact tabs can be tagged; a glob keeps its tab part in the signed
  rules above.
- **Each sealed address** carries the sender's tag, signed inside the address by the sender's node, and the target's
  tag beside it. The control plane matches rules by tag and decides exactly, so `needsAllow` isn't needed for tagged rules.
  The receiving node refuses a message whose tags aren't HMAC of the tabs it opened, and still checks the signed
  rules, so a control plane that ignores the tags gains nothing.
- **Rotation:** a node makes a new key when it's moved or its tabs' tags should change, and the admin's device tags the
  policy again under it. Addresses carry the version; a node accepts the newest version and the one before it for ten
  minutes, the life of an address.
- **What the control plane learns:** which messages go to or come from the same tagged tab, over time, never the tab. It can't
  guess and check short tab names without the key.

## People's messages

What a person says in a session (from the phone, the dashboard or a page's chat) can come sealed to the session's
node, so the control plane passes it on without reading it (`sealed` on `POST /v1/sessions/say`). The plane still
decides it as for any say: who's saying it, to which session, the share a page's chat opens, how often, and how
big the sealed message is. Its audit log records "say a sealed message (N bytes sealed to the node)" with the
message's ID, never the words, and it writes no line of its own in front of them.

- **What's sealed.** The words, the pictures and the files, with the node and session they're for (the session by
  its ID, since a tab can be renamed), the message's ID, the person, where they wrote it and when. It's sealed to
  both of the node's keys, as a secret put is.
- **Who signs it.** The person's phone, with its approver key or its messages key. The node checks the signature
  against the approver key as the sign-in service pins it at the moment of delivery, so a device removed since it sent
  the message fails. The approver key asks for Face ID or a fingerprint at every signature, so the phone also keeps a
  messages key: a hardware key of its own that signs messages without asking, and signs nothing else. The approver key
  vouches for it once (one prompt), and the phone posts that vouch to the sign-in service. A message signed with it says
  so (`signedWith: messages`), and the node fetches the vouch and checks its signature itself, with the pinned approver
  key: the sign-in service can withhold a messages key, never make one up. A node takes such a message only once it
  agrees the link capability `say-messages-key`, so the phone seals with that key only for nodes that check it. A message
  signed by the person's own device isn't marked as the plane's word on a node that doesn't trust its plane. The
  dashboard and a page's chat have no key of the person's: their node seals and signs the message for them (`say.seal`
  in the plugin's grants, and the policy naming it in `act_for_people`). The session's node takes such a message only
  from a node whose key is anchored at the sign-in service (never one it first meets), and only when that node is the
  person's own or has the same owner as the session's node. On a node a person owns, only that person may be spoken
  for, and only by a node of theirs. Between nodes a team or the organisation owns, or nodes nobody owns, the person
  is whoever the vouching node's plugin says is signed in, as far as the control plane lets it act for them
  (`act_for_people`): nothing personal binds it, so give such plugins a node of their own. Each person gets at most
  30 messages a minute that check out (a message whose signature or signer fails doesn't count).
- **What the node checks.** That it opens with its keys, is for this node, this session and this message, was
  sealed in the last ten minutes, and hasn't been taken before (its hash is remembered like a sealed address's
  delivery ID). Then it writes the line naming the speaker itself, `From <name> (<where>): `, unless the person
  owns the node as the sign-in service says. If the owner can't be checked, the line is written. The control
  plane's word on who's speaking only supplies the name it shows, and only when it names the same person.
- **No clear messages.** With `says: {sealed: true}` in node.yaml, the node takes no say in the clear from the
  control plane, whatever the plane says about itself:

```yaml
says:
  sealed: true
```

Turn it on once the apps the node's people use seal their messages: until then their messages are refused. The
dashboard and pages seal theirs once they have the `say.seal` grant; the Fleetlayer app seals with its messages key for
every node that agrees `say-messages-key` ([the phone app guide](guides/phone-app.md#sealed-messages)), and once it
has sealed to a node it never sends that node a message in the clear again, even after signing out of the fleet and
back in.

The dashboard's and pages' node keeps the same rule for its plugins: it remembers each node it has sealed a message to
(`sealed-say-targets.json` in its state). When a message to one of those can't be sealed, or to a node whose keys it
has, the plugin sends nothing and says why. Only when nothing shows the session's node takes sealed messages does a
plugin's message go in the clear. Pages chat waits for a session's ID rather than send without one.

Needs you's notes and follow-ups are sealed too. The control plane serves what a note's words follow (`notePrefix` on
each item, `followUpPrefix` on each row of the history), so the app or the dashboard writes the whole note, seals it,
and posts `{sealed, messageId, key}` to `POST /v1/todo/<id>/note` or `POST /v1/todo/done/<id>/note`. The plane checks
the item is the person's and passes the note on unread. A sealed follow-up to a session the plane says has ended is
refused (409, `ended`): resuming takes the words as the session's first prompt, which the plane can read, so the
client sends them only when the person chooses to resume.

Answers to a session's questions are sealed the same way. Each answer's words go sealed together with the options
the person chose, in an envelope of its own kind (`fleetlayer.answer/1`). The envelope is tied to one question: its ID
is `answer:<form>:<version>:<question>`, or a SHA-256 of that under `fleetlayer-answer-id/1` when it's longer than 64
characters or has a `/`. The app or the dashboard posts the answer with `sealed` in place of `text`, and the chosen
options stay readable beside it, because the plane needs them to settle the item. Done with a note on a step posts
`{sealed}` to `POST /v1/todo/<id>/done` the same way. The plane's history keeps the choice and "(sealed)" where the
words were.

The node builds the ID again from the answer the plane passes on and opens the envelope before the form's plugin sees
it. It checks everything it checks for a message. It also checks that the options sealed inside are the ones the plane
passed on, and that the person who signed it is the one the plane says answered (`by.id`). So the plane can't move
the words to another question, flip a choice beside them, or pass one person's words on as another's. An answer isn't
claimed once, as a message is: the plugin takes only the first answer to each version of a form, so a copy sent again
after a lost reply is answered as already answered. The node tells the plugin which answers it opened, and the plugin
never sends their words back through the plane: an ended session it resumes for one gets a first message naming the
question, and the agent reads the answer on its node (`fleetlayer ask status <id>`). Once a node takes sealed messages, the app and the dashboard seal
every answer to it, with words or without, so its choice is the person's word. The node checks the signer's person
ID. The handle beside it (`by.person`, which a form's `to` names) is the plane's word, as a message's name is.

`says: sealed` refuses only messages, not answers. An answer typed in a session's terminal reaches the node through
the plane unsealed, and the node can't tell it from one the plane made up. So on such a node an answer that comes
unsealed, its choice and any words, is still the plane's word.

## The API

- `GET /v1/seal-keys`: `{bindings: [...]}`, the current binding of each admin device still in the fleet key. Each is
  `{root, signer: {kid, alg, key}, recipient, at, sig}`; check it against the fleet key yourself.
- `POST /v1/seal-keys`: one binding. Taken when it names this control plane's fleet key, its signer is one of the fleet key's admins,
  the signature checks out and it isn't dated in the future (400 or 403 otherwise), and it's newer than the one stored
  for that signer and its sealing key isn't bound to another device (409 otherwise). It needs no token:
  only the signer's key can make one.

## The format

What's signed is a few lines of `name length:value` under `fleetlayer envelope v1` (a binding: `fleetlayer seal key v1`), the same format as the fleet key, so the command line, the nodes and the apps build identical bytes. A test
vector shared by the Rust library (`fleetlayer_plane::envelope`) and the phone app (`Envelope.kt`, and the earlier
Swift core's `Envelope.swift`) checks them.
