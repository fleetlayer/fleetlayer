# Access control: running agents with least privilege

Agents act on what they read. An agent that reads email, issue trackers, web pages or public submissions can be
steered by whoever wrote them (prompt injection), and every other agent it can reach inherits that risk. Fleetlayer's
access control decides, for every agent on every machine:

- whom it may **message**;
- which **tools** another machine shares it may use (a browser signed in as you, a database shell), and which of their
  **calls** (send an email, read a calendar), with the server's credentials kept where the agent can't read them;
- which **sync bundles** it may send (secrets, skills, AGENTS.md files that other machines apply);
- what it may **read**: the fleet's sessions, their summaries and catch-ups;
- which channels it may **subscribe** to and **publish** events on.

It's enforced in the control plane, so an agent can't route around it, and the rules live in a file in git that the
agents they limit can't change.

## Principles

1. **Deny wins.** A rule that forbids something can't be undone by a broader rule that allows it, whatever order
   they're in. (Ordered first-match rules make "allow `*@server`" quietly allow `tool:browser@server` too.)
2. **The person decides, the agents report.** Rules come from a file a person commits. An agent that hits a rule gets a
   refusal that says so, every refusal is recorded, and the agent's job is to tell its person, not to work around it.
   A person refused in the phone app or the dashboard reads it in plain words ("You can't chat in fitness on
   app-builds. If you need it, ask one of your fleet's admins."), and the event that records it reads "Refused:
   masha can't chat in fitness on app-builds"; the rule behind it is in the audit log and `acl explain`. These words
   come from the copy deck (`crates/fleetlayer-protocol/copy.toml`, `[refusal]`).
3. **Least privilege is learned, then enforced.** New rules can run in audit mode first: they record what they would
   refuse without refusing it. `fleetlayer admin acl suggest` writes the smallest rules that allow what agents
   actually did.
4. **Untrusted input stays marked.** A message from an agent in an untrusted group arrives labelled as outside data,
   so the agent that receives it treats it as it would treat the email itself.
5. **Every decision can be explained and tested.** The dashboard's Architecture page draws the whole policy as a
   matrix (its Access layout: every node against everything it could reach), `acl explain` names the rules behind a
   decision; `acl test` checks a file of expected decisions, in CI, before a change ships.

## Who and what

| Kind | Written as | Example |
|---|---|---|
| A session | `<tab>@<node>` | `billing@laptop` |
| A session, as a share keeps it (by its ID, [below](#session-shares-one-session-opened-to-a-person-or-a-team)) | `session:<session id>@<node>` | `session:4f2c…@laptop` |
| A shell or script | `-@<node>` | `-@server` |
| A plugin (a runner that carries out approved actions) | `plugin:<name>@<node>` | `plugin:runner@triage` |
| A shared tool | `tool:<name>@<node>` | `tool:browser@laptop` |
| A shared command | `command:<name>@<node>` | `command:rack-gateway-run@laptop` |
| A sync bundle | `sync:<bundle>@<node>` | `sync:file-sync/skills@laptop` |
| A secret a person puts on a node | `secret:<name>@<node>` | `secret:openai@laptop` |
| A channel | `channel:<name>` | `channel:ci` |
| A webhook endpoint's settings and parser (`read` to see them, `write` to change them: only from its owner node); it's its owner node's owner's | `endpoint:<label>` | `endpoint:sentry` |
| A group | `group:<name>` | `group:untrusted-input` |
| A person, a team, the admins | `person:<handle>`, `team:<name>`, `role:admin` | `person:sam` |
| A web service, or someone's data in it | `service:<name>[/<owner>/<path>]` (an owner only for the services in `owner_paths:`) | `service:mail/sam/inbox` |
| An internet host a role may connect to | `host:<name>[:<port>]` | `host:api.github.com`, `host:*.pastebin.com` |
| A page, or an app, in a space | `page:<space>/<path>`, `app:<space>/<name>` | `page:handbook/*` |
| What someone owns | `owned-by:person:<handle>`, `owned-by:team:<name>`; `owner` in `to` | `owned-by:team:support` |
| A machine a provisioner made, and its owners ([below](#provisioners-nodes-made-for-machines)) | `machine:<provisioner>/<profile>` (or `/*`); `machine-owner` | `machine:machines/build` |
| The sessions the asker started | `children` in `to` | `to: [children]` |
| A session on another node than the asker's | `another-machine` in `to` | `to: another-machine` |
| An agent from outside this tenant | `outside` | |
| Every [outside agent](outside-agents.md) (only `outside-agent`, a pattern naming its label, or its address take one in) | `outside-agent` | `*@muse`, `kiwi@muse` |
| A peer's agent, as a message's target ([connected fleets](connected-fleets.md#messages-across)) | `<tab>@<node>@<peer>` | `desk@home@acme` |

Rules for messages bind messages to a peer's agents too (`deny` and `only` on `<tab>@<node>@<peer>`), on top of the
pairs both admins make; whether a peer's agent may write to yours is decided by your pairs alone.

An endpoint's settings decide what its deliveries become, and a parser attached to it reads every raw delivery and can
drop them, so `write` on `endpoint:<label>` is never enough alone: the agent must also run on the endpoint's owner
node (`fleetlayer admin endpoint owner <endpoint> <node>`). With the built-in `default: allow`, that makes the
owner's role the only one that can change an endpoint; a rule can narrow it further, to one of that node's sessions.
Changing an endpoint's subject template can also make its events reach other sessions' subscriptions, which is one
more reason to keep it with its owner.

A session also answers to its session ID (`<id>@<node>`) and to every tab name it has had, and a caller may name it
any of those ways. A `deny` rule holds under all of them: written for its ID or an old tab name, it still refuses.
Allow rules and `only` lists are decided under the tab name it has now, the name people write rules for, so a
session's ID that no rule names is never a reason to refuse. A session named by a tab it used to have is decided under
the tab it has now. Its node sets its tab names, so an agent you don't trust to rename its tab belongs on a node of its
own. A resume is decided as a start of the session it resumes, under that session's names, as well as of the tab it's
given, and its first prompt, if it has one, as a message from you into that session (a subscription's resume, by the
session's own node, as `start` alone). A resume doesn't make you its parent, so under the session's own tab it needs
neither `close` nor `read` of it: you can resume a session you can't read. Under another tab it needs both, since the
session would then go by a name your allow rules cover. A session that ended long ago, which its node no longer lists,
still has its own tab: the control plane asks its node for the tab it last had, and decides the resume under that name.
Only a session neither knows a tab for counts as renamed by any tab. Approvals and reasons are asked once, under the
tab name.

`*` matches any run of characters. A node is one machine, or one Unix user on a shared machine: the node is the trust
boundary, because every process of that user can claim to be any of its sessions. Give an agent you trust less its
own Unix user and its own node ([Run an agent that reads strangers' text](guides/untrusted-input.md)).

The same goes the other way: a plugin is only as trusted as the agents on its node. A process running as that Unix
user can read the node's token, link as the node and send requests as any of its sessions or plugins
(`plugin:runner@<node>` included). So a rule that gives a plugin more than its node's agents (a runner allowed to
start sessions elsewhere) holds only if the plugin runs under a different Unix user, with its own node, whose token
the agents can't read. Put a runner of approved actions beside an agent that reads untrusted input on a node of its
own, and name that node in the rule.

A service that isn't on any agent's Unix user (a deck in a container, a bot) sends messages as `service:<name>` with a
`send` token (`fleetlayer admin token add <name> --scope send`, then `POST /v1/messages`). It's a member of the
token's tenant, rules name it like anyone else (`who: service:deck`), and its messages are delivered as from that
service, marked untrusted only if `untrusted:` lists it. The same token closes a session, answers its prompt or types
an allowlisted slash command into it with `POST /v1/sessions/act` `{to, action: "close" | "answer" | "command", …,
why?}` (`prompt` and `answers` for an answer, `command` for a command), decided as `close`, `answer` or `command` for
`service:<name>` and answering the node's `{node, sessionId, tab, done}`. `action: "restart"` (`reason?`, `now?`)
restarts it (`fleetlayer session restart`), decided as `close`: whoever may close a session may restart it.
`action: "set_model"` (`model`) moves it to another model for that session only (`fleetlayer session model`), also
decided as `close`. `action: "interrupt"` and `"send_now"` press its Esc or send now, decided as `interrupt`, asked
for each press by default (below). A signed-in person's own model change, from the phone or the dashboard, is their
`attach`.

Saying something in a session as the person (`POST /v1/sessions/say` `{to, text}`) is different: an agent
takes it as the person's own words, approvals included. So it takes a delegate token acting for a signed-in person
(the `Fleetlayer-Person` header, as the dashboard sends), is decided as that person's `attach` on the session (by
default, people may on sessions of nodes they own), is audited as them with the exact text (only its size when it comes [sealed to the session's
node](envelopes.md#peoples-messages)), and arrives exactly as written, whether it came from the dashboard, the phone or a page's [chat](plugins/pages.md#chat). It may have up to
400 lines (10,000 characters from a person), and no line can start with `/` or `!`. A send token, an agent or a node can't say anything. Whoever holds a delegate token
can speak as any member with `attach` on a session, with no fresh passkey, so a service holding one runs under its
own Unix user with the token out of agents' reach. Both routes are rate-limited: 20 a minute per caller, 10 a
minute per session, answered with 429 (`-32016`) past either; a try the node refuses as busy (409) did nothing and
doesn't count. A person's own device holds a device token instead (`fld_…`, [protocol](protocol.md), section 4): it acts as
that one person only, says, answers and resumes as them under the same checks and limits, and reads only what their
`read` allows. A `speak` token does the same for a service that only speaks for people (a page's chat and Share pane): it says,
resumes and shares pages (`/v1/shares`) as the person it names, reads the fleet's sessions, and nothing else. Either token resumes a session for the
person it names (`POST /v1/sessions/resume`
`{node, sessionId}`): checked as their `start` on `<sessionId>@<node>`, rate-limited the same
way, and audited as them. They stop a session's turn (`POST /v1/sessions/interrupt` `{to}`, the person's Esc) and have
it read its queued messages now (`POST /v1/sessions/send-now`), empty its input line (`POST
/v1/sessions/clear-input`), send a message of theirs held there as it stands (`POST /v1/sessions/send-anyway`), run one of its slash commands (`POST /v1/sessions/command`) and move it to another model (`POST /v1/sessions/model`), checked as that person's `attach`: what they could do at its terminal. A person renames a session's tab (`POST /v1/sessions/rename`) as their `close` on it and their `start` on the new name: rules are decided by a session's name, so renaming a session to `deploy` would otherwise bring it the rules written for `deploy@<node>`. An agent or a service moves a session to another model as its `close` (above), and stops its turn or presses send now with `interrupt` on the session, asked for each press by
default (the person sees `press Esc in review@home to stop its turn`), and the node presses nothing while a prompt
or menu shows, or (in Claude Code) someone is typing.

People who never sign in, for test rigs and automations: `fleetlayer admin person add <handle> [--name <text>]`
adds a member with no way to sign in at all (no invite, passkey or sign-in device can give them one), role
`automation`, in no team: no role rule and no default for people or admins applies to them, and their role can't be
changed. What does apply: rules that name `person:<handle>`, rules for everyone (`who: "*"`), and a team's rules if
an admin adds them to that team by hand, so keep those in mind. Only a device token an admin issues (`fleetlayer admin device add <handle> --label <what
it's for>`) acts as them; keep it where no agent can read it (another Unix user). `person list` marks them. Use one
for a rig that speaks in its own sessions, never a delegate or speak token, which can name any member.

For the same reason, a node always sees, messages and drives its own sessions with no policy check: a message to a
session on the same node is delivered straight to it, and so is `fleetlayer attach`. `message`, `read` and `attach`
are checked when the session is on another node.

A pattern matches people only if it says so (`person:…`, `team:…`, `role:…`, or a group that names them): a bare `*`
in `who` is every agent. People have their own default, `default_people: own`: anything to what they own; read what
their teams own, chat in and start sessions on their teams' machines (`attach`, `start`) and put secrets on them
(`put_secret`, from their own devices); nothing else until a rule shares it. Everyone also signs in to the phone app
(`sign_in` on `service:mobile`), and the tenant's admins sign in to and administer its services. Each request is decided in the tenant that owns what it
touches, membership first; between agents, in every tenant either one is a member of. The verbs `sign_in`, `admin`
and `write` are for services and pages, and `admin` and `write` ask first by default. All of it, with
`owners:` and `agents_elsewhere`: [`docs/sso.md`](sso.md). An agent can't take a
person's name: a session whose tab is named like a person, a team, a role or a plugin (`person:…`, `team:…`, `role:…`,
`group:…`, `service:…`, `owned-by:…`, `plugin:…`) is listed as `tab-<name>` (an `access.reserved_name` event says so, once), so
it's decided as the agent it is, and a node's request naming such a caller is refused.

## Plugins that read for people

The dashboard shows each signed-in person the conversations they may read. A machine that seals its transcripts seals
each page to the node that asks, so the dashboard reads through its own node, as `plugin:dashboard@<node>` for the
person ([Reading sealed conversations](dashboard.md#reading-sealed-conversations)). Its node opens the person's sealed
summaries for it the same way ([Reading sealed summaries](dashboard.md#reading-sealed-summaries)). The policy names
each plugin that may do that:

```yaml
act_for_people: ["plugin:dashboard@gateway"]
```

- **One plugin on one node each,** never a pattern: no rule, default or `*` grants it.
- **Decided as the person:** their `read` on the session, under every name it goes by, as on their phone. The plugin's
  own rules don't widen it, and a person who isn't a member is refused.
- **Audited** as `act_for` by the plugin on `person:<handle>`, and on the session's machine as a transcript read by
  the plugin for that person's ID. Opening a person's sealed summaries is audited once a day for each person.
- **Sealing what they say** (`say.seal`): the plugin's node seals a person's message to the session's node and signs it
  for them ([People's messages](envelopes.md#peoples-messages)). The session's node takes it only from a node anchored
  at the sign-in service that's the person's own or has the same owner, and on a node a person owns, only for that
  person.
- Every process of that node's Unix user can claim to be the plugin, and so read as anyone it serves: give the node a
  Unix user of its own, with no agents.

## Mail plugins

The emails the fleet sends for its agents (a [page by email](plugins/pages.md#sending-a-page-as-an-email)) go through a
mail plugin the policy names, since it receives the email's content and the person's address:

```yaml
mailers: ["plugin:mail@gateway"]
```

- **One plugin on one node each,** never a pattern, tried in order: the first that runs (as its own node reports) and
  may read the page sends it. A plugin that declares the `mailer` role but isn't named is never asked.
- With no `mailers`, nothing is sent: the agent is told an admin names one.

## People calling plugins

A signed-in person can call a plugin that takes calls from people, such as ending a lease from the dashboard's Leases
page (`POST /v1/plugins/call`, [protocol](protocol.md#3-initialization-and-roles)).

- **The person comes from the connection:** their device, or the dashboard's delegate token naming them. Never from
  what the call says, and never a page's chat.
- **The plugin decides,** asking the policy as that person. The leases plugin ends a lease only for someone who may
  `close` its holder's session (its owner, or an admin), and shows what another person's lease claims only to someone
  who may `read` the holder's session.
- **Only the methods the plugin lists for people** reach it: the node refuses any other.
- **Audited** as `call` by `person:<handle>` on `plugin:<name>@<node>`, with the method and its arguments, before the
  call goes out, and again as `denied` when it's refused.

## Provisioners: nodes made for machines

A provisioner (the [machines plugin](plugins/machines.md)) rents servers and turns each into a node. It asks the control plane for
those nodes, and the policy says what it may make:

```yaml
provisioners:
  - node: machines                 # the provisioner's node: a Unix user of its own
    max: 10                        # nodes it made that may exist at once
    profiles:
      build: { names: build-*, team: infra }
      agents: { names: agents-*, team: agents }
```

- **Only a node with no agents.** The control plane refuses a provisioner whose node has ever had a session or loads
  a harness plugin: any agent of that Unix user could read its token. It runs as a user of its own.
- **Only for a call the policy allowed.** Each node it makes, and each join token for a machine it resumes, cites an
  allowed call on its own tool (`machines` unless `tool:` says otherwise): `create/<profile>`, `resume/<name>`, or
  `wake/<profile>` for one it starts by itself. The control plane recorded that call when it allowed it, checks it,
  and marks it used. So a stolen provisioner token alone makes nothing: it takes a fresh call that your rules allowed
  (and the person approved, where they ask), in the audit log.
- **Owned by the profile's team,** with the caller of that call shared in. A machine the plugin wakes by itself is the
  team's alone.
- **Its names are its own.** `fleetlayer admin node add` and `node join-token` refuse a name under a provisioner's
  patterns, so nothing else can take `build-9`.
- Every node it makes, suspends (a paused machine: its token stops working, its key stays) or removes is published on
  `access` (`node.provisioned`, `node.suspended`, `node.deprovisioned`, `node.join_token`) and audited.

In rules, `machine:<provisioner>/<profile>` matches anything on a machine's node, as the control plane recorded it,
never by name: give the AI auth hub's setup tokens to build machines with `{who: "plugin:claude-accounts@hub", can:
sync, to: "machine:machines/build"}`, and a node someone enrolled as `build-7` by hand gets nothing. `machine-owner`
matches the owners of the machine a call names (`tool:machines/destroy/build-1@machines`): the caller that asked for
it, other agents of the same person, and the people in the owning team (and their agents). The team owns each
machine's node, but that makes nobody on it an owner: an agent on one of the team's machines owns only the machines it
asked for, so it can't keep extending its own machine or pause and destroy its neighbours unasked.

Fleetlayer's default `ask:` rules for each provisioner's tool (`machines`, or its `tool:`): each `create`, `resume`
and `wake` is asked (they spend money); `extend`, `pause`, `pause-force` and `destroy` are asked unless the caller is
a `machine-owner`; `list`, `show` and `profiles` aren't asked. These go to the tenant's admins (`approvers: admins`),
whoever owns the provisioner's node. Subjects in `untrusted:` can never create, resume,
wake, pause, extend or destroy a machine.

Each join token a provisioner gets is bound to the node key it placed on the machine: only a node that proves it holds
that key can trade it, so a token read on its way to the machine is useless to anyone else, and is spent when someone
tries. That holds only while the key and the token never travel together: the machines plugin places each over its
own SSH command once the box is up, never in the provider's user data (which the provider keeps and shows in its
console). A key is never bound for two nodes.

## Agents cleaning up after themselves

An agent that starts a session for a side job should be able to close it, and read it, without being allowed to close
everyone's. `children` in `to` is the sessions the asker started:

```yaml
allow:
  - { who: "*", can: [close, read], to: [children] }
```

Each session counts by its own newest start (`fleetlayer session start` or `handoff`), recorded under its session ID, and a request counts only if every session it reaches is the asker's:

- **By session, never by tab.** Starting a new session in a tab another session once had makes you the parent of the
  new one only, not of the earlier ones (their transcripts stay theirs). A name that reaches two live sessions needs
  both to be yours.
- **A resume never moves it.** Resuming a session makes nobody its parent. If the parent it had is still running, that
  parent is its parent again (and is told once more when it's done); otherwise it has none from then on.
- **Only a start that reported its session.** A start counts when the session's ID came with it (the start's own
  answer, or the node's report of its own start). One that didn't (the node couldn't say yet) grants nothing for
  `children`, even once the session in its tab is matched to it for notices: that match is a guess.
- **Ended children stay readable** by their parent: a session's start stays with it, even once another session
  starts in the same tab.
- **Recorded in the session's own tenant**, the one its node belongs to.
- **The parent is a session too:** a session that starts another is its parent by its own session ID (its node
  vouches for it), so it keeps its children when it's renamed, a new session in its old tab doesn't inherit them, and
  when two sessions share a tab only the one that started a session has its `children` rights. A shell (`-@<node>`) is the
  node's own user, so a shell's starts count for every shell on that node. That's why a shell is the parent only of
  sessions it starts on its own node: one it starts on another node has no parent, and closing or reading it takes a
  rule of its own.

A `deny` rule still wins over it, and `ask:` rules can use it too. `acl test` cases take `startedBy: <who>` to test
such rules offline. Previews (`fleetlayer me`'s list of what you may do, `acl explain`) don't work out `children`, so
they may show as refused what such a rule allows; the real request decides. The list of subscriptions is decided by tab name (a subscription
doesn't record its session), so a new session's starter can see which channels an earlier session in that tab
subscribed to: names only, never their events.

## What an agent reaches under `default: allow`

`default: allow` lets an agent do what no rule refuses, **within what its node's owner reaches** (sc-9040). On a fleet
of one person that's everything, as it always was. With several people on one control plane, one person's agents never see,
message, attach to, start in or use the tools of another person's sessions, not even their names in `fleetlayer fleet`,
until a rule allows it or the session is shared:

| The agent's node is owned by | It reaches |
|---|---|
| a person | that person's nodes and things; things their teams own, to `read` and `message` (and their channels, to `subscribe`); the tenant's; nobody's, but what's on a machine nobody owns, a channel nobody owns, and a pages or app space or service path that names nobody (a space called `personal`) only while one person signs in, or when the person is an admin (below) |
| a team | that team's nodes and things; the tenant's; nobody's, but what's on a machine nobody owns, a channel nobody owns, and a pages or app space or service path that names nobody only while one person signs in; its members' sessions, to `message` only (the rule `default_team_message`: a shared 'ci' session telling whoever pushed), and once the tenant has more than one person each such message arrives as outside data, its sender labelled "a team's session: anyone in the team can steer it" |
| the tenant (or the agent is one of the tenant's services sending as itself, `service:<name>` with a send token of this tenant) | everything in the tenant: the tenant's own infrastructure (sign-in, pages, the AI auth hub, a secrets source) |
| nobody | everything while the tenant has at most one person who signs in; otherwise only the tenant's things and nobody's (a channel nobody owns, and a pages or app space or service path that names nobody, included: its machine is the admins') |
| someone who doesn't belong to this tenant: a person who isn't a member, another tenant, or another tenant's team (and any node another tenant enrolled) | nothing here, even when admitted (unlike a node nobody owns), until a rule or a share allows it |

**A team's message into someone's own session is marked, not stopped.** The receiving agent reads it as outside data
(and so does a session a team's agent starts, resumes or hands off to there, where a rule lets it, with its first
prompt and its handoff note, and a session on the team's machine telling its parent there that it's done) and is told
who can steer its sender, but it can still answer, and the team's session can read the reply. Even a
person's own agent on the team's machine counts as the team's: anyone in the team can steer it. To keep a private
session out of reach, deny `message` to it from the team's machine in the policy.

**A service is its token's tenant's alone.** `service:<name>` is a member only of the tenant whose send token it
used. Another tenant's token of the same name is refused here, even towards an agent, and never counts as this
tenant's infrastructure.

**The tenant's things are shared, never taken over.** Once the tenant has more than one person who signs in, an agent
that isn't the tenant's own may `read` the tenant's nodes, open their tools (`use_tool`), and `message` their
sessions, and each message arrives as outside data, its sender labelled "not one of the tenant's own agents". A
session on the tenant's node reaches everything, so anything that drives one would too. That's why each tool call
(`call`), each run of a shared command (`run`, which runs as the tenant node's user), and `start`, `attach`, `command`,
`interrupt`, `answer`, `close` and `sync` stay with the tenant's own agents, its services, and a rule that names who
may (`{who: "owned-by:team:eng", can: run, to: "command:deploy@build"}`). A rule rather than a per-tool or per-command
setting in the node's config: what a node shares is the node's to say, but who may use it is the policy's, decided and
audited in one place. The tenant's own nodes reaching out (the AI auth hub's and a secrets source's syncs to people's
nodes, the pages, sign-in and Slack plugins) are its own reach and unchanged.

**A workload token is for the admins' machines.** A [workload token](guides/openbao.md) (`service:workload/<audience>`,
nobody's) opens whatever its audience keeps, such as OpenBao's secrets. Once the tenant has more than one person who
signs in, the sign-in service gives one by default only to the tenant's machines, the admins' and machines nobody
owns (the admins', as above). A member's machine, and a team's (machines rented through the machines plugin
included), needs a rule naming the audience (`{who: "*@anas-mac", can: read, to: "service:workload/ana-vault"}`).
Don't give `service:workload/*` an owner with `owners:`: as the tenant's, every agent may `read` it again.
A control plane of one person is unchanged (sc-10307).

**Sensitive tools are left out of the default.** With more than one person who signs in, the default never gives a
[sensitive tool](#sensitive-tools) (a shared browser, writable shared folders) to someone else's agents: not on the
tenant's node, not on a node nobody owns, and not even to the tenant's own agents for a person's tool. Only the
tool node's own agents (and its owner's) keep it. Anyone else needs a rule with `confirm_sensitive: true`, or a strong
approval where an `ask:` rule asks; `acl explain` says so ("a sensitive tool on the tenant's node needs a rule with
confirm_sensitive: true"). No built-in service opens another node's shared tool, so none needs such a rule. A control plane of
one person keeps the default as it was.

**A channel nobody owns is for admins' agents.** Channels carry whatever their source sends: a repository's CI with
its issue and pull request text, a Matrix room, forwarded mail. Once the tenant has more than one
person who signs in, an agent may subscribe to a channel nobody owns only when its node's owner is an admin, its node
has no owner (only an admin enrols one, so a machine nobody owns is the admins', sc-10305), or it's the tenant's own;
a member's agents are refused (sc-10255). So give a machine someone else uses an owner: one left without
(`node add --no-owner`) hears what the admins' agents hear, and reads and writes the pages and app spaces that name
nobody (sc-10302), even after the admin who enrolled it leaves. Give a channel an owner
with `owners:` (`"channel:ci": team:eng` for a team's repositories, `"channel:matrix-home": person:ana`), and its
owner's agents (or the team's members') subscribe to it; or allow one subscription with a rule (`{who: "*@anas-mac",
can: subscribe, to: "channel:ci"}`). `session.status`, `access` and `secrets` stay open to every agent: their events reach each subscriber only
when they're its own (the sessions it may read; its owner's requests and machines). A subscription that stops being allowed stops at its next event, and is said, once: an
`access.subscription_stopped` event goes to the agent itself and its owner, and to the admins when the agent's machine
is nobody's (never another person's agent), and an `access.subscription_resumed` follows when it's allowed again
(sc-10305). A watch rests on the same grant but isn't said: it ends when it fires. A control plane of one
person is unchanged.

**A webhook endpoint is its owner node's owner's.** Its settings and parser show what a sender delivers (a parser
sees every raw payload), so once the tenant has more than one person who signs in, an agent reads an endpoint
(`fleetlayer endpoints`, `fleetlayer endpoint config`) only when its node's owner owns the endpoint's owner node (or
is in the team that does, or the endpoint is the tenant's); one no node owns (or whose node isn't this tenant's) is for
admins' agents and agents on machines nobody owns, like what's on a machine nobody owns (sc-10308). In the dashboard,
a person who isn't an admin sees only the endpoints they may read. `owners:` can name an endpoint's owner instead
(`"endpoint:sentry": team:eng`). On a control plane of one person, an endpoint on a team's machine is the team's, like its
sessions; everything else is unchanged.

**Who owns what isn't a node's:**

- **A service's data**, `service:<name>/<owner>/<path>`, belongs to `<owner>` (a handle, or `team:<name>`) only for
  the services whose paths say so: `owner_paths:` in the policy, by default `[inbox, mail, quietdeck]`. Every other
  service's targets belong to nobody, whatever their path holds: `service:leases/<kind>/…` and
  `service:workload/<name>` name no one, even when a person's handle is spelled the same. A policy's `owner_paths:`
  replaces the list (`[]` for none).
- **A page or app space** named after one of the tenant's people (`page:sam/…`, `app:sam/…`) is that person's. Other
  spaces belong to nobody unless `owners:` says, and `owners:` always wins (`"page:sam/*": team:eng`). The control
  control plane knows which node hosts each space, but not who owns it: the tenant's pages node hosts everyone's spaces. An
  invite, a new person or a domain join can't take a handle that names a space `owners:` gives someone else
  (`page:handbook/*` owned by a team refuses the handle `handbook`; a join takes `handbook-2`).
- **What's on a node, by `owners:`**, goes by the node alone: `"*@<node>"` or `"-@<node>"` (its sessions, shell,
  plugins, tools and commands). A pattern naming a tab (`ci@*`, `tool:browser@laptop`) is refused, since agents name
  their own tabs and any session called `ci` could otherwise claim the owner.

A message to a person (`person:<handle>`) always reaches them. So on a company's control plane, enrol the machines that run
shared services with `--owner tenant`, the machines that run shared agent sessions with `--owner team:<name>`, and each
person's own machines as theirs. `acl explain` names `default` or `default_team_message` when one of them decides. A
member who doesn't want a team's agents messaging their sessions asks an admin for a `deny` rule (`{who:
"owned-by:team:eng", can: message, to: ["owned-by:person:sam"]}`).

Streams are decided when they open. A tool or command stream, or a terminal, opened while the control plane had one person
stays open when a second person joins, until it closes; the next one is decided under the new reach. Close long-lived
streams (or restart the nodes) when a control plane gains its second person.

`link/access_check`, how a service asks the control plane about someone (the sign-in service, pages, the dashboard),
answers any node that's a member of the tenant, about any person in it: those services exist to check people who
sign in to them. A node files requests (with an audit entry, or an approval request) only in its own agents' names and
people's: about another node's agent, or a service (`service:<name>`), it may only look (`peek`), and a service files
its own requests with its send token. About sessions it answers only a yes or no, only looked at: whether a person may
`attach` to one (a page's chat), whether an agent may `read` another's (what a lease claims), and whether a person may
`read` or `close` one or a node's own `-@<node>` (the leases plugin, for the dashboard). So a plugin granted
`access.check` can learn what any member may do with any session, and nothing more.

Approval requests follow ownership too (see [who decides a request](#who-decides-a-request)): a member's own requests go
to her, and an admin sees only those that go to the admins, and their own agents'. Two views still show more than one
person's reach, on purpose: the pages service reads every session's status, to show
each page's chat whether its own agent is working (a viewer sees only that one); and `/v1/handoffs/{id}`,
`/v1/subscriptions` and `/v1/endpoints` answer only admin, service and unscoped read tokens, never a person's device
or a token scoped to a person.

## The policy file

```yaml
version: 2
default: allow                 # what happens when no rule applies: allow (within the agent's owner's reach) or deny

groups:
  untrusted-input: ["*@triage", "*@scraper"]    # agents that read text strangers wrote
  people: ["*@laptop", "*@server"]

# Forbidden, whatever any other rule says.
deny:
  - who: group:untrusted-input
    can: [use_tool, sync]

# These agents may do these things only to these targets (and reply within 24 hours to whoever wrote to them).
only:
  - who: "*@scraper"
    can: [message]
    to: ["research@laptop", "-@server"]
  - who: group:untrusted-input
    can: [read]
    to: []                     # no fleet view, no summaries, no catch-ups of other sessions

# Allowed when the default is deny (and not forbidden above).
allow:
  - who: group:people
    can: [message, use_tool, read]
    to: ["*"]

# Messages from these agents are delivered as outside data.
untrusted: [group:untrusted-input]

# How much an agent may send, and how many sessions it may start.
limits:
  - who: group:untrusted-input
    messages_per_hour: 60
    distinct_recipients_per_hour: 10
  - who: "plugin:runner@*"
    starts_per_day: 3          # at most 3 sessions started or resumed in any 24 hours

# Rules that record what they would refuse, without refusing it. Promote them once the log is quiet.
audit:
  only:
    - who: "*@server"
      can: [message]
      to: ["*@server", "planning@laptop"]
```

Verbs: `message`, `use_tool`, `call` (one tool call through [the MCP gate](#the-mcp-gate)), `run` (one run of a
[shared command](guides/shared-commands.md), on `command:<name>@<node>`), `sync`, `read` (the fleet view, summaries, catch-ups; a node that may read nothing of
another, not even `-@<node>`, doesn't see that node in the fleet view at all), `subscribe`, `publish`, and
`start` (start or resume a session on another node), `interrupt` (stop its turn with its Esc, or press Claude Code's
send now, asked for each press by default), `close` (close one), `answer` (answer the prompt a
session is blocked on: a question, a plan, or a permission prompt, which approves what it asks), `command` (type an
allowlisted slash command such as `/compact` into an idle session, asked for each command `for: once` by default),
and `attach` (type into a session's terminal;
watching it is `read`; for a person, also saying something in a session through `POST /v1/sessions/say`, withdrawing a message of theirs a say left in its input box, and its
Stop and Send now buttons, `POST /v1/sessions/interrupt` and `/send-now`), and `connect` (reach an internet host, `host:<name>[:<port>]`, asked by
the [egress plugin](egress.md) for a role's node: `-@<node>`), and `share` (open one page to a named person, or one session to a person or a team, below), `email` (email a page,
`page:<space>/<folder>`, to a person who turned pages by email on: [sending a page as an email](plugins/pages.md#sending-a-page-as-an-email)), and `put_secret` (hand a node a
secret sealed on the person's device, on `secret:<name>@<node>`: [handing a secret to a session](credentials.md#handing-a-secret-to-a-session);
an agent's first put to a node asks, like `sync`; sessions listed in `untrusted:` never get it), and `spend` (let a
session carry on on the [overflow account](usage.md#an-overflow-account), paid with extra usage, on the session:
asked each time, sessions listed in `untrusted:` never get it). Give an overseer that answers for the person `answer` by name, never
through a broad rule: `allow: [{ who: "plugin:runner@<node>", can: answer }]` with `answer` denied to everyone else.

**Limits.** `messages_per_hour` and `distinct_recipients_per_hour` count messages; `starts_per_hour` and
`starts_per_day` count sessions started or resumed through the control plane (from another node, or by a plugin with
`session.start`, whatever node it starts on). Where several rules match, the tightest of each applies. A start past
its limit is refused with the limit named, and published as an `access.denied` event; a start that fails doesn't count.
Both counts are kept in the control plane's database (a sender's messages for an hour, starts for a day, and only
for senders a limit covers), so a limit holds across a restart. A session started from
a shell or a session on its own node, through the node's socket, isn't decided by the control plane and isn't counted:
give a runner the plugin method so its starts are decided and counted as `plugin:<name>@<node>`. Like every rule
about a node's plugin, the cap guards against mistakes, not against the node itself: any process of the node's Unix
user can use the node's socket, so a runner that must be held to its cap runs under a Unix user of its own, with its
own node, where the agents can't reach its socket.

## Asking the person: approval and justification

Some actions are fine when the person agrees, and wrong when an agent decides alone: starting a session on another
machine, using a signed-in browser on a bank's site, sending a secret. Two tools, both borrowed from
[Rack Gateway](https://github.com/DocSpring/rack-gateway)'s MFA step-up and command justifications:

```yaml
ask:                           # allowed once the person approves; an approval holds for `for`
  - who: group:agents
    can: [start]
    to: ["*"]
    for: 10m
  - who: "*"
    can: [call]
    to: ["tool:executor/call/tools.*.send*@gate"]
    for: once                  # one call, with exactly the arguments the person saw
justify:                       # the agent must say why, in one line, and it goes in the audit log
  - who: "*"
    can: [use_tool, sync, start]
```

Approvals are on by default: a policy that leaves `ask:` out asks before `start`, `attach`, `answer` and `close` (an
approval holds 10 minutes), before each slash command typed into a session (`command`, `for: once`, showing the
command), before each Esc or send-now an agent presses in another session (`interrupt`, `for: once`, showing the
session), and
before each agent's first `use_tool`, `sync`, `admin`, `write`, `connect` or `put_secret` to a target (it holds 30 days; one for
`use_tool`, `sync` or `connect` renews while it's used, so it lapses only after 30 days unused), the safe start for a
fleet you don't know yet. Each run of a [shared command](guides/shared-commands.md) (`run`) asks too, `for: once`:
the person sees the program and the arguments it will run, and an approval holds for exactly those. So does each
session an agent lets spend extra usage on the overflow account (`spend`, `for: once`). It's money, so it's asked even
when your own `ask:` rules leave `spend` out: for any agent and session no rule of yours covers, it's asked each time,
and a rule that covers them only sets how long an approval holds. An open [role window](#the-admin-window-a-role-thats-off-until-you-start-a-timed-window) skips it like
any other ask, so a window you open covers turning the overflow account on too. A message to a
session on another node asks once for each pair of nodes (`message` to `another-machine`, `for: 30d`, renewed while
it's used): the person reads "Messages from laptop to server", with "planning on laptop wants to message review on
server" below it, and Allow lets every session on laptop message every session on server, now and later, until it
lapses unused or they revoke it in Approvals, which shows when it was last used. The other way round is its own pair. Messages on the same node never ask; nor does a
reply to a message the control plane delivered, nor a session's word to the session that started it, both as the
control plane recorded them, never as the sender says. The approval is keyed by the two nodes as the control plane
knows them (each one's name, when it joined and its signing key), so a node that joins again under the same name, or
changes its key, asks again. A node is the unit here, not a computer: two nodes on one computer (two Unix users) are
two nodes. The message itself isn't kept while it waits: the sender is told it waits for approval, hears the answer
and sends it again. Each share an
agent makes asks too (`share`, `for: once`, [below](#shares-one-page-opened-to-one-person)). Reading the person's signed-in browser for cookies (`sync` on `sync:cookies-from-browser/<set>@<target>`, asked by the
[cookies plugin](plugins/cookies.md) before each read) asks every time (`for: once`); keep that rule in a policy of your
own even where you turn other asks off. That holds with no policy applied too: a tenant with no policy is
decided by the built-in default (`default: allow` and these asks), which `acl show` prints. A fleet of autonomous agents turns it off with `ask: []` (and
`justify: []`). An `allow` rule doesn't skip an ask: to stop asking for something, list `ask:` without it (`ask: []`
turns asking off). An `ask` match refuses the request with a request ID and publishes an `access.ask` event on the `access` channel (for
an Inbox card, a phone push, or whoever subscribes); once the person approves it, the agent tries again and the same
agent, verb and target pass without asking again for `for` (or until someone [revokes it](approvals.md#taking-an-approval-back)); `for: once` allows one use, and for a tool call through
the MCP gate only with the same arguments. A refusal stands for an hour. A justification is one line of plain text, 16 to 1000 characters, with no
hidden characters; a request that needs one and has none is refused with a message saying so. Agents give it with
`--why "…"` on `fleetlayer msg send` and `fleetlayer mcp`, or in `FLEETLAYER_WHY` (handy in an MCP server's
configuration), and it's recorded with the decision in the audit log. There are no `justify:` rules by default.

### Who decides a request

A request goes to whoever owns what it's about, never to every admin by default:

- **The owner of its target**, when a person or a team owns it: a start on Sam's laptop, a tool on it, his page space.
  A team's goes to the team's members.
- **The tenant's admins**, when the tenant owns it: the household's shared machines, its hub, a provisioner that
  spends its money.
- **The asking agent's owner**, when nobody owns it and that owner is an admin, or the only person who signs in.
  Otherwise the admins: a member never approves her own agent into something nobody owns, and a sensitive tool nobody
  owns always goes to the admins.
- **The file's owner**, admin or not, for a change an agent proposes to a person's own instruction file
  (`own:<name>@<node>`): the machine holding it writes it only with that person's device signature. A proposal for a
  file whose owner isn't in the fleet is refused.

Once a tenant has more than one person, a machine nobody owns is the admins' alone: a member's agents don't reach it.
So is a pages or app space that isn't named after someone's handle (a space called `personal`), and a path of a service
that names owners (`owner_paths:`) that names nobody. Give every machine an owner before you invite someone, and give
each such space to whoever it belongs to in `owners:` (`"page:personal/*": person:sam`; a handle with `.` or `_` can't
name a space, so it always needs this). A space given to a team or the tenant is read by everyone's agents there, and
written by theirs only with an `allow` rule that names `write`. The tenant's first admin becomes the owner of every node nobody
owned when they joined, so requests about those go to them alone, not to every admin: give a node to the tenant (`fleetlayer admin node owner <node> tenant`) to share its
requests among the admins.

Sealed summaries follow the same owners, as an admin confirmed them at the [sign-in service](plugins/signin.md): the
admins' devices read the summaries of the admins' machines, a person's own devices read those of her machines, and
once the sign-in service shows machines of two people or teams, a machine seals only to other machines with its owner
([summaries](plugins/summaries.md#sealed-summaries)). A machine's owner counts only for the key its sealing keys were
anchored to, never for another machine pinned later under the same name.

Whoever it goes to sees it (`GET /v1/approvals`, the app, their phone's push) and decides it, with their device, approve
token or passkey; nobody else does. A person also sees their own agents' requests, without deciding the ones that go to
someone else. The admin token and the operator's command line still decide anything, and the audit log then says whose
it was, except on a control plane whose approvals come only from people's devices
([`chain_approvals`](device-chains.md#control-planes-whose-approvals-come-only-from-chains)), where they only refuse. The request's `goesTo` names who it went to (none for the admins).

An `ask:` rule can send its requests somewhere else with `approvers:`: `admins`, `team:<name>` or `person:<handle>`
(`owner`, the default, is the rules above). Admins are trusted to set these: the default only keeps each person's
business theirs.

```yaml
ask:
  - { who: "*", can: [call], to: ["tool:deploy@*"], for: once, approvers: admins }   # releases: the admins decide
```

Role windows, promotions, instruction proposals and reads of the tenant's OpenBao secrets still go to the admins, and an approver key's enrolment to its own
person. Refusals and audit-rule warnings on the `access` channel follow the same line: an admin's feed leaves out those
about another person's agents (or a team's they're not in), unless they may read that agent.

The list of verbs that can change things is exhaustive in the code, and a test checks every request the control plane
handles maps to a verb: something unlisted fails closed.

## Sensitive tools

Some shared tools act as their owner: a [shared browser](guides/browser.md) is signed in to their sites, and
[shared folders](plugins/shared-folders.md) that allow upload or delete change their files. Such a tool is
**sensitive**: its node says so (`sensitive: true` in node.yaml, on by default for those two, `sensitive: false` turns it
off) with a warning, Fleetlayer's or the node's own (`warning:`):

> browser@laptop acts as sam: their signed-in sites and files. Only give it to agents you'd trust with that.

```yaml
tools:
  - name: bank
    command: bank-mcp
    sensitive: true                      # any tool can say so
    warning: Moves sam's money. Only for agents sam trusts with it.
  - name: screenshots
    command: fleetlayer-shared-folders
    args: ["--folder", "screenshots=~/Screenshots", "--upload", "screenshots"]
    sensitive: false                     # writable folders are sensitive by default; this turns it off
```

The warning matters only when the tool reaches **someone else's agents**: an agent on another person's node, a team's
node or the tenant's node. On a control plane with more than one person who signs in, a tool on a node nobody owns is someone
else's for every agent; on a control plane of one person, it's that person's. The owner's own agents never see any of this. For
the others, giving the tool is never banned, but always confirmed with the warning in front of whoever gives it:

- **A rule grants it only when it says so.** An `allow` that would let someone else's agents `use_tool` or `call` a
  sensitive tool needs `confirm_sensitive: true` on that rule. Without it, the rule still applies to everything else
  and to the owner's own agents, but leaves those requests out (`acl explain` says so: "allow[0] would allow it, but
  … the rule needs confirm_sensitive: true"):

  ```yaml
  allow:
    - who: "*@dana-laptop"
      can: use_tool
      to: "tool:browser@sam-laptop"
      confirm_sensitive: true          # sam means to lend dana's agents the browser
  ```

  `acl apply` and a policy file the server applies itself (`serve --policy-file`) both apply the file, and list each
  such rule as a warning, confirmed or not (in the log, and under `warnings` on `/healthz`, never as degraded). Each
  confirmed grant is recorded in the audit log. Rules are checked against the tools the
  nodes last reported (the control plane keeps each node's list).
- **An approval** (`ask:` on `use_tool` or `call`) is a strong one: only Touch ID, Face ID or a passkey approves it.
  Its `detail` is Fleetlayer's own words (who asks, the warning, how long it holds); what the agent wrote (its reason or
  tool call) comes apart, as `agentDetail`, marked as the agent's. It goes to the **tool's owner** (or, for a team's
  node, the team's members), who may approve it even if they aren't an admin; the tenant's admins approve it when the
  tenant owns the tool or nobody does, or when a rule sends it to them (`approvers: admins`, [who decides a
  request](#who-decides-a-request)), and the audit log then says it was decided by an admin, not the owner. It holds for **this one connection**, until
  the connection closes, and a day at most: an `ask:` rule may say a day or less (`for: 2h`), and anything longer, the default's 30 days
  among it, becomes `for: once`. Whoever approves can't make it longer. A held approval never renews with use, and every
  connection opened under it is closed when it ends, so the agent asks again. An open role window doesn't skip it. An
  approval given before the tool was sensitive doesn't count, and a tool that becomes sensitive has its open
  connections closed. A fleet with `ask: []` asks nothing: its rules decide, and the first point guards them.

The default reach leaves these tools out too: see [what an agent reaches](#what-an-agent-reaches-under-default-allow).
If the control plane restarts before a node has sent its tool list again, it decides from the list it kept, and a tool
no list describes (a node that hasn't reported since the upgrade) counts as sensitive for someone else's agents until
its node says otherwise (`acl explain` decides from the kept lists). The calling node names its sessions, so a
caller name with a line break, control or hidden character is refused before it can appear in Fleetlayer's words.

## Grants with an expiry

Any `allow`, `deny` or `only` rule can say when it stops applying, so a grant made for a job ends with the job instead
of living on because nobody remembered to remove it:

```yaml
allow:
  - who: "*@ops"
    can: use_tool
    to: "tool:db@server"
    until: 2026-12-31            # the start of that day, UTC; or a timestamp: 2026-12-31T18:00:00+13:00
    why: the migration to the new database
```

After it, the rule is as if it weren't there. A `justify:` rule can have one too.

## Shares: one page opened to one person

Someone who may `share` a page (`page:<space>/<folder>`) can open it to a person of the same tenant, the way a document
is shared: from the page's Share pane, or an agent with `fleetlayer pages share <space>/<folder> --with <handle>`.

- **`share` is a verb like any other.** People may share what they own (`default_people: own`); an agent shares when a
  rule allows it (to let each person's own agents share that person's pages and no one else's: `only: [{who: "*",
  can: share, to: [owner]}]`), and Fleetlayer's default `ask:` rules put each agent's share to its person (`for: once`, with the
  page and the person in front of them). A policy with its own `ask:` list decides that for itself.
- **A share opens `read` of that one page, and nothing else:** not the space's list (`page:<space>/*`), not another
  page, not writing (unless it lets them change the page, below).
- **It fills only the gap no rule decides.** A person's read that the policy refuses because no rule allows it is
  allowed while a share holds; a `deny`, an `only` list or a membership refusal still refuses, and `acl explain`
  names the share (`shared with them by person:nathan (share sh_…)`).
- **It lasts while its sharer may still share the page**, decided as their own request would be (a role's window
  that's closed ends an agent's shares), until it's ended or its `--for` runs out, and while the page's folder is
  there: the pages service ends the shares of a folder that's gone within seconds, so a folder made again under the
  same name opens to nobody. It's kept by the person's ID, so a handle given to someone else later doesn't inherit
  it. Each sharer has their own share: sharing again extends yours, never another's. Removing a person from the
  tenant ends every share to them and every share they made, so inviting them back brings none back.
- **Ending takes effect at once for decisions**; a page the person has open is refused at its next check, within a
  minute (the pages service remembers a decision for a minute; ending one from its Share pane forgets it there and
  then).
- **Recorded:** each share and each end is in the audit log, with the sharer's reason, and published as a
  `share.created` or `share.ended` event on the `access` channel. `fleetlayer admin shares list` shows them, `shares remove <id>`
  ends one (a page's `read` share with the chat and edit shares beside it, as every other way of ending it does). The sharer, the person it's shared with and anyone who may share the page can end it too.

**Asking a page's agent.** A share can also let the person ask the page's agent for changes, through that page's
chat only: the Share pane's "Can ask this page's agent for changes: it acts with your agent's access", or `fleetlayer
pages share … --chat`. It's a `chat` share beside the `read` one. The control plane then lets that person say
something to the page's session when the pages service sends it with its `speak` token, naming the page (the service
decides which session a page names, as it does for chat), and only to the session the page named when it was shared.
It fills only the gap no rule decides (a `deny`, an `only` or a `justify:` rule about the person still decides), and
holds while the
sharer may still share the page and attach to that session themselves, so nobody hands over more than they have.
Ending the `read` share ends it too.

**Letting the person change the page.** The Share pane's "Can change the page themselves", or `fleetlayer pages
share … --edit`, adds a `write` share of that one page beside the `read` one, so they can [edit](plugins/pages.md#editing)
it from the browser. It holds only while the sharer may change the page themselves and their `read` share of it holds
too: ending the `read` share, however it ends, ends this one, and sharing again without it takes it away.

## Agents setting people's notifications

An agent sets its node's owner's notification settings, and someone else's only for a session it started, or one on its
own node shared with them, while they allow it; a permission prompt the person may answer still reaches them when an agent muted it.
Each change is audited as `notify`. [Notifications](notifications.md) has the rules.

## Session shares: one session opened to a person or a team

A session's owner can share it with a person or a team of the same tenant, so it shows in their fleet without opening
anything else of theirs: `fleetlayer session share review --with dana --why "…"` (an agent asked to share), or
`POST /v1/shares` from the person's device or the dashboard (a `delegate` token naming them; never the pages service's
`speak` token, which shares only pages). Built on the same shares as pages, with the same rules: `share` is a verb
decided like any other (people may share their own sessions; an agent's share goes to its person under the default
`ask:`), a share fills only the gap no rule decides (a `deny`, an `only` list or a membership refusal still refuses),
and it lasts while its sharer may still share the session, until it's ended or its `--for` runs out.

- **Kept by the session's ID**, as `session:<session id>@<node>`, never by its tab: sharing `review@laptop` keeps the
  running session's ID. A renamed or resumed session keeps its shares; a new session in the same tab starts private.
- **Two levels.**
  - `read` (the default): the session shows in their fleet (`fleetlayer fleet`, the MCP `fleet` tool, the phone, the
    dashboard), and its transcript, summaries, `session.status` events, catch-ups and handoff notes open to them.
    Nothing else of the owner's appears: of a node they may not read, the fleet gives only its name, beside the
    session, which says who shared it (`sharedBy`).
  - `chat` (`verb: chat`, `--chat`): `read`, plus `attach` (saying things in it, as themselves: what they say starts
    with a line naming them) and `answer`. **Answering lets them approve the session's prompts, permission prompts
    included**, so they can approve what your agent does there. Only share chat with someone you'd trust with that.
    Each answer through a share is in the audit log with the person, the prompt and the share's ID. **Only a person
    makes a chat share**, from the dashboard or the Fleetlayer app: one asked for by an agent (or anything on a node
    claiming a session's name, `fleetlayer session share --chat` included) is refused outright, whatever the policy
    lets it share, with a line saying only its person can make it. Agents can make read shares. **A chat share needs
    the person's passkey from the last ten minutes**, the same proof a change to people needs (the sign-in service
    tells the control plane each time someone uses their passkey): from a device or the dashboard alike, `POST
    /v1/shares` with `verb: chat` is refused otherwise ("A chat share lets them approve prompts as you, so it needs
    your passkey first"), and the refusal is audited. The passkey counts only in the sign-in session that used it:
    the dashboard's own sign-in for the person at it, or the one a device was added from. Someone else's real sign-in
    in another browser makes nobody else's session fresh. A held passkey (one an invite added, until the operator
    approves it on the sign-in machine with `fleetlayer-signin passkeys approve`) never counts, however recent, and
    the refusal says so. The dashboard asks for the passkey when Chat is chosen. A read share never needs it.
- **To whom.** A person, or a team (`--with team:<name>`): its members as they are at each decision, sub-teams
  included, so someone who joins later is reached and someone who leaves the team isn't. Someone who leaves the tenant
  is never reached.
- **Their agents.** Only with `--agents` (`agents: true`), and only on a `read` share: the agents on nodes the grantee
  owns (for a team share, the team's nodes) may read it too. A chat share never reaches agents: asking for one with
  agents is refused ("chat shares are for people only").
- **What it never opens:** starting, closing, interrupting (Esc and send-now), resuming or slash commands in the
  session, and never `share`: the grantee can't pass it on. A person's Esc and send-now are decided with shares left
  out, so only their own access lets them.
- **Only the session it was made for.** The node is asked by the shared session's ID, and refuses when it isn't
  running. A tab name reaches the one live session in that tab: a shared session that
  stopped (even while its node still lists it) never carries its share to the next session there, and stays readable
  by its ID.
- **Nobody gives what they don't have.** At every decision the sharer must still be allowed to `share` the session, and
  for what a chat share opens, to `attach` and `answer` it themselves outright (a sharer whose answers need approval
  each time can't hand that over unheld), decided from the rules alone. Losing one closes what the share opens until
  it's back. A team share ends when the team is removed, so a team made again under the same name inherits none.
- **Nothing about others' sessions.** A share request (to share, list or stop) from someone who may not share the
  session is refused the same way whether or not it exists.
- **Recorded:** each share and each end is in the audit log and published as `share.created` or `share.ended` on the
  `access` channel; the grantee is told with `person.shared` on `people` (the session's tab and node, and whether
  they may chat). `fleetlayer session shares [<tab>]` lists them, `fleetlayer session unshare <tab> --with …` ends
  one, as do `POST /v1/shares/<id>/end` and `fleetlayer admin shares remove <id>`.

The API: `POST /v1/shares {target, to, verb?, agents?, until?, why?}` (`target`: `session:<id>@<node>` or `<tab>@<node>`;
`to`: a handle or `team:<name>`; `verb`: `read` or `chat`), `GET /v1/shares?target=…` and `?with=me` (shares to them
and their teams), and `POST /v1/shares/<id>/end`.

## The admin window: a role that's off until you start a timed window

Some work needs an agent that can change everything: install packages, edit system files, rotate production keys. Keep
that agent in a role of its own (a Unix user with its own node) and mark the role `activation: window`. It then has no
rights at all until the person starts a timed window for it:

```yaml
roles:
  admin:
    who: "*@server-admin"        # the role's agents: everything on its node
    activation: window           # off until a window is approved (the default is `always`)
    longest: 1d                  # the longest window the person may approve (default 1d)
    asked_by: "*@laptop"         # who else may ask for a window, or close it early (its own agents always may)
    why: changes the server itself

allow:                           # what the role may do while its window is open
  - who: "*@server-admin"
    can: [use_tool, sync, message]
```

- **Off:** every request by the role's agents, or to them, is refused, whatever the rules say: no messages, no shared
  tools (its own included), no secrets or bundles delivered to it, no sessions started on it from elsewhere, nothing it
  reads (the fleet view, summaries, readings), and its sessions don't show in anyone else's fleet view. The refusal
  says how to ask. This is the part that's enforced: it's decided in the control plane, which the role can't change.
- **Asking:** one of its agents runs `fleetlayer role activate admin --for 1h --why "upgrade postgres to 17"`. That
  files an ordinary approval (verb `activate`, target `window:admin`), so it reaches the person like every other
  approval, with the reason. A request for longer than `longest:` is refused, and so is a request from anyone the role
  doesn't name.
- **Open:** once approved, the role's rules decide as for any agent, and its `ask:` rules don't ask again: the window
  is the approval. Every decision in the window is written to the audit log with the window's ID. Bundles held back
  while it was off are sent at once. `fleetlayer me` and `fleetlayer role list` show when it ends.
- **The end** (its time, `fleetlayer role deactivate admin`, `fleetlayer admin role deactivate admin` or `DELETE
  /v1/windows/admin`): the role is off again at once, and its node closes every session it has, removes everything
  delivered to it (`fleetlayer secrets forget`, [Credentials](credentials.md#using-a-secret-without-seeing-it)), runs its `on_end` hook, and confirms. The node
  keeps the window's end on disk and closes it by itself at that time, linked to the control plane or not, and after a
  restart.
- **Hooks**, in the node's config, run with `FLEETLAYER_WINDOW_ROLE`, `FLEETLAYER_WINDOW_ID`,
  `FLEETLAYER_WINDOW_ENDS_AT` and `FLEETLAYER_WINDOW_STATE` (`open` or `closed`). On the role's own node `on_end` runs
  at the end. A node of a more trusted Unix user can watch the role and run `on_start` and `on_end` both: that's how a
  sudo rule is added for the window and removed after it, since the role's own user must never be able to add it
  itself. Hooks must be safe to run twice. Every node a window concerns confirms its close, the watching ones too, and
  the nodes a window opened on are recorded, so a policy change mid-window (another node, or a shorter `longest:`,
  which ends it at once) still reaches them.

  ```yaml
  windows:
    - role: admin
      on_start: [sudo, -n, /usr/local/sbin/admin-window, open]
      on_end: [sudo, -n, /usr/local/sbin/admin-window, close]
  ```

- **Who approved** is kept with the approval and written in the window's audit entry; a window closed before the
  control plane's loop saw it open is still recorded, audited and closed.
- **Watched:** opening and closing are published as `access.window.opened` and `access.window.closed` on the `access`
  channel. A window whose nodes (the role's, and those watching it) haven't confirmed closing it within five minutes of its end, or that didn't close
  cleanly (a hook failed, a session wouldn't close), shows in the control plane's `/healthz` and in the node's health
  and heartbeat until it's fixed.

Prefer credentials whose lifetime is the window, so the end is real even for a copy the agent kept: AWS STS sessions
(`aws sts assume-role --duration-seconds 3600`, up to the role's maximum session duration), GitHub App installation
tokens (an hour), short-lived database users. A static key the role saw could have been copied: rotate the important
ones on a schedule. The whole setup, sudo rule included: [An admin role that's off until you start a timed window](guides/admin-window.md).

### Approving from a deck or an inbox

Whatever shows the person approvals (a deck, an inbox, a phone app) can decide them too, and show windows: a card for
each request, a card for each open window with its end time, and a Close button.

**Its token.** Give it an `approve` token, never the admin token (on a control plane with
[`chain_approvals`](device-chains.md#control-planes-whose-approvals-come-only-from-chains), approve tokens only refuse):

```sh
fleetlayer admin token add deck --scope approve --owner sam
```

An approve token reads approvals and windows, approves and refuses requests, and closes windows. Nothing else: no
fleet view, no events, no policy. It decides as its owner, who must be one of the tenant's admins when it's used (a
token whose owner left or stopped being an admin is refused), and each decision is recorded as `person:sam (token
deck)`, with the approval and in the audit log. Making and removing tokens is recorded in the audit log too.

**Where it lives.** The approve token can approve anything an agent asks for, so keep it where no agent can read it:
under the deck's own Unix user (or its server), never in the agents' user, the triage agent's, or any user whose node
runs agents (the rule from [Who and what](#who-and-what): every process of a Unix user can read what its agents can).
An approve token grants no longer than each request asked for (a `for: once` request stays once, whatever `for` the
deck sends), so a stolen one can't turn a short ask into a standing grant, and every attempt it makes, refused ones
included, is in the audit log.

**A passkey to start a window.** Approving a role window (a request with verb `activate` on `window:<role>`) with an
approve token needs the owner to confirm that one request with their passkey first, at the sign-in service's
`/stepup?tenant=<slug>&approval=<id>&return=<url>` page ([the sign-in service](plugins/signin.md#confirming-a-request-with-a-passkey), "Confirming a
request with a passkey"). The sign-in service reports it to the control plane,
which accepts the approval within 5 minutes, once; without it the approval is refused with a 403 that says so. The
control plane enforces this, not the deck. Refusing a window, closing one and every other approval need no passkey.
The admin token needs none either: it's the operator's, and stays on the server.

**A service people sign in to.** The [dashboard](dashboard.md) decides as whoever is signed in to it, not as one owner.
Its token has the `delegate` scope:

```sh
fleetlayer admin token add dashboard --scope delegate
```

A delegate token reads the fleet like a read token, and like one it reads every event's body on every channel
(`GET /v1/events`, [Events](events.md)), unless the request names a person in `Fleetlayer-Person`: then `GET
/v1/fleet` and `/v1/events` answer with only what that person may read, as for a read token scoped to them (below).
Every other route answers a delegate token as before. To decide a request or close a window, it names the signed-in
person in a `Fleetlayer-Person` header (their person ID, the sign-in's `sub`); that person must be one of the tenant's
admins, the decision is recorded as `person:sam (via dashboard)`, and starting a window needs that person's own passkey
step-up, as above. Without the header, or for someone who isn't an admin, it's refused and audited. Naming a person,
it reads `GET /v1/approvals`, `/v1/windows` and `/v1/approver_keys` as them, and so does a person's device token: an
admin reads everything, each request with `mayDecide: true`. Anyone else reads, read-only (`mayDecide` and `mayClose`
false), their own:
- requests about them, and from the agents and nodes they may `read` (a request by ID they can't see is a 404);
- the windowed roles whose `who` or `asked_by` names them, and those roles' windows;
- their own approver keys, which they may also remove.

**A view-only dashboard.** A [view-only dashboard](dashboard.md) gets a token with the `view` scope instead
(`fleetlayer admin token add dashboard-view --scope view`). It reads what the person named in `Fleetlayer-Person`
may read (the fleet, events, handoffs, summaries, readings, search, transcripts and their approvals, every one with
`mayDecide` and `mayClose` false), and never anything with its own rights: a request naming nobody, or someone who
isn't one of the tenant's people, is refused, and so are the routes that don't filter to a person (tools,
subscriptions, endpoints, links, a handoff by ID), as for a read token scoped to one. The control plane refuses it every change, whoever it names, an admin
included: deciding or closing anything, saying, stopping or resuming in a session, starting one, sharing, people,
links, guests, notification settings, approver keys and policy. So a dashboard's view-only mode doesn't rest on the
dashboard alone: a compromised view-only dashboard still can't change anything. Without a sign-in service, the control plane's owner signs a browser in to it
with a [browser key](browser-keys.md).

**A read token for one person.** A service that shows one person their fleet and events (a deck, a bridge) gets a read
token scoped to them, not one that reads everything: `fleetlayer admin token add deck --scope read --owner sam
[--channel 'rooms.*,session.status']`. It reads `GET /v1/fleet` and `/v1/events` as Sam may (the sessions he may read;
an event about a session only if he may read it; any other channel only if he's an admin or a rule lets him
`subscribe` to it), on its channels only ([Events](events.md#reading-events-from-a-service)). It also reads, as Sam:
`GET /v1/summaries` (only summaries of sessions he may read, decided by each summary's own session ID),
`/v1/handoffs` (only those with an end he may read, the other end left blank, never a note) and `/v1/readings` (from
the nodes he may read). A delegate token reads `/v1/handoffs` the same way when its request names a person in
`Fleetlayer-Person` (with nobody named, it reads them all, as before), and reads a session's transcript (`GET
/v1/sessions/timeline`, `/record`, `/subagents`, `/image`) only as the person it names, checked as their `read`:
never with its own rights. A scoped read token may ask for a catch-up of a session it may read (`POST
/v1/sessions/<id>/catchup`); writing one uses the summaries plugin's model. It can search every node's transcripts as
Sam (`POST /v1/search`, only the nodes and sessions he may read), unless it has `--channel`: a token limited to
channels reads events only. Every other route refuses it. Note that
`default_people: allow` lets every member's scoped token read every channel other than sessions, `access` included.
A child's notice and a turn name another session only when the token's person may read it. `GET /v1/token`
tells a service which scope its token has. A delegate token can act as any of the tenant's admins for everything but
starting a window, so it lives under the service's own Unix user, like an approve token.

The step-up is reported by the sign-in service with its own token, which the control plane takes at its word: it
doesn't check the passkey assertion itself. So the sign-in token counts as much as a passkey for every admin of every
tenant (sign-in tokens aren't bound to one tenant). Run the sign-in service under its own Unix user (or in its own container), with its
token readable by no agent. A step-up covers one request, for the
window length its page showed, once, within 5 minutes; it's kept by person ID, so someone given an old handle later
inherits nothing, and so is an approve token's owner.

**The API:**

- **The request** is an ordinary approval with verb `activate` and target `window:<role>`. `GET /v1/approvals` lists it
  (`{"id": "ap_…", "from": "ops@server-admin", "verb": "activate", "to": "window:admin", "status": "pending", …}`), the
  `access.ask` event announces it, and `POST /v1/approvals/<id>` `{"approve": true, "for": "1h"}` (admin or approve
  token) starts the window. `for` can shorten it; the window never runs past the role's `longest:`. The reason the agent
  gave is in the audit log (`asked for admin's window for 1h; why: …`).
- **`GET /v1/windows`** (read, admin or approve token): `{"roles": [{"role", "state", "endsAt"?, "id"?, "longestMs",
  "member"}], "windows": [{"id", "role", "requestedBy", "openedAt", "endsAt", "closedAt", "closedBy", "unconfirmed",
  "problem"}]}`. `state` is `open`, `pending` (a request waiting, `id` is its approval) or `off`. `windows` lists the 50
  most recent, newest first: `closedAt` is null while open, `unconfirmed` lists the nodes (the role's, and those
  watching it) that haven't confirmed closing it, and `problem` says what went wrong if one reported a problem. Times
  are milliseconds since the epoch.
- **`DELETE /v1/windows/<role>`** (admin or approve token): close it now. `{"role", "closed"}`, with `closed` false
  when none was open. A pending request for the role is withdrawn too.
- **Events** on the `access` channel: `access.window.opened` and `access.window.closed`, with subject
  `window:<role>`, body `{"id", "role", "endsAt"}` and dedupe key `<kind>:<id>`. Subscribe to the channel to update a
  card without polling.
- **For the sign-in service** (its own token): `POST /v1/signin/approval_view {tenant, approval}` → the approval
  (`{id, from, verb, to, detail, status, holdMs, createdAt}`, 404 when missing or another tenant's), and `POST
  /v1/signin/stepup {tenant, person, approval}` → `{approval, person, expiresAt}`, 403 with the reason when the person
  isn't one of the tenant's admins or the request isn't a pending role window.

## Roles that never ask

Approvals are on by default, but a role whose work never needs the person (a homelab agent, a CI runner) shouldn't
ask: list `ask:` with that role left out, through `except:`. Writing `ask:` replaces every default ask, so list the
ones you keep, as here.

```yaml
ask:
  - who: "*"
    except: ["*@homelab", "*@ci"]    # these roles get on with it
    can: [start, attach, answer, close]
    for: 10m
  - who: "*"
    except: ["*@homelab", "*@ci"]
    can: [command, interrupt, run, share]
    for: once
  - who: "*"
    except: ["*@homelab", "*@ci"]
    can: [use_tool, sync, admin, write, connect, put_secret]
    for: 30d
  - who: "*"                            # every read of the browser's cookies, for every role
    can: sync
    to: "sync:cookies-from-browser/*"
    for: once
```

Their `deny` and `only` rules still hold; only the asking stops. Keep asking for roles that touch production or
money, and give the rest standing approval.

## The audit log

Every decision (allowed, denied, asked, approved) is written before the action happens, and if it can't be written,
the action is refused: the control plane fails closed. Repeats of the same denial within a minute are written as one
entry with a count, so a looping agent can't flood the log. This follows Rack Gateway's audit log, built for SOC 2.

The log is an append-only Merkle tree, the structure Certificate Transparency uses (RFC 6962 hashing):

- **Each entry is a leaf.** Its hash covers every field. When someone other than the control plane acted, the entry
  also carries their own signed statement, exactly as they signed it, so whoever checks the log checks their
  signature too.
- **Each entry is signed.** With every entry, the control plane signs a checkpoint of the tree as that entry left it:
  its size and root, as a signed note in the C2SP format that transparency logs and their witnesses use. A root covers
  every entry before it, so changing, reordering or removing any entry breaks the signature of every entry after it.
  The signing key comes from the secret in `audit_key_file`. Without one, it comes from a fixed public seed: that
  catches accidents and careless edits, but not someone who can edit the database and sign again.
- **Published outside the database.** Removing the newest entries leaves a valid log, unless a checkpoint covering
  them is kept somewhere else. With `audit_anchor_dir`, the control plane writes the latest checkpoint and the tree's
  tiles (hashes only, never entries, in the C2SP tlog-tiles layout) to a folder outside the database every minute the
  log grew, and keeps one checkpoint an hour in its `checkpoints/` history, never overwritten. Use another machine's
  disk, a git repository, or write-once storage such as S3 or B2 Object Lock. The published checkpoint is replaced
  only by one whose tree contains it unchanged: if the log no longer does, the control plane leaves it as evidence and
  reports itself degraded.
- **A changed tree is written down.** Before each entry, the control plane checks that the stored tree is still the
  one the last entry signed. If it isn't, it reports itself degraded, writes a signed `mismatch` entry saying which
  rows were changed, and stops publishing until someone runs `audit verify`.

`fleetlayer admin audit verify` rebuilds the tree from the entries and checks it against the stored hashes, every
entry's signature and every published checkpoint. The server does the same for a scheduled check at
`GET /v1/audit/verify`. Entries written before the log became a tree keep their HMAC chain, which `audit verify`
still checks. It reads the database as one snapshot, taken after the anchor folder, so entries written, published or
pruned while it runs are checked next time rather than reported as removed or changed.

### How long entries are kept

Every entry is kept unless the settings file says otherwise. With `audit_retention_days` (30 at least), the control
plane prunes older entries once a day:

- **Only entries someone outside has seen.** It prunes only up to the latest checkpoint published to
  `audit_anchor_dir` or cosigned by a witness. With neither, it prunes anyway, and `audit verify` says the pruned
  entries were never committed outside the database.
- **The tree stays whole.** The newest pruned position, the horizon, keeps its entry and its signature, and every one
  of the tree's hashes stays (about 64 bytes an entry). `audit verify` starts from the horizon and checks it the way it
  checks every entry: against the stored hashes and its signature. It also checks the horizon against the retention,
  against the published checkpoints and cosignatures, and against the prune's own entry.
- **Each prune is in the log.** A `pruned` entry names the horizon, how many entries went, the retention and whether
  they were archived. With `audit_anchor_dir`, the horizon is also written to its `horizons/` folder, never
  overwritten. A lookup of a pruned entry says "pruned (before the horizon of …)".
- **An archive, if you want one.** With `audit_archive_dir`, the entries go there first, one gzip file of JSON lines
  per prune (mode 0600), and a failed write stops the prune. The files hold everything the entries held, so keep them
  as safe as the database. `audit verify` checks them against the tree.

A prune that fails reports the control plane degraded in `/healthz` until one succeeds (it tries again hourly).

### Statements nodes sign

A node signs what it does for others into the audit log, so the log holds the control plane to what the node said, not only
to what the control plane says happened. Two kinds, by how often they happen:

| Waits for its receipt, and doesn't happen without one | Signed in batches, every twenty seconds |
| --- | --- |
| A shared command run (`run`, `command:<name>`) | A shared tool call, checked by the MCP gate or not (`call`, `tool:<tool>/<call>`): who called and its arguments hashed with a key only the node holds |
| Secrets resolved for a run from OpenBao (`resolve`, `secrets:bao`): the references, the reason and the command, never the values | A bundle sent (`send`) or applied (`apply`), on `sync:<bundle>`: its version, to or from whom, its item names |
| Secrets a plugin seals for another machine, such as a 1Password reveal (`seal`, `sync:<plugin>/reveal@<node>`): the item names | A session started for someone (`start`, `session:<id>@<node>`) |
| A password typed into a page (`fill`, `secret:<reference>`): who asked, the site and the reason | Another machine's request of this one (`serve`, `link:<method>`), as it arrives (refused ones too): a terminal opened, a session acted on, a transcript read or searched, a catch-up summary, a message delivered, a page served, an owned file read or applied; who asked and of what, never the text |
| A handoff (`handoff`, `handoff:<id>`): from where to where, and a hash of the session start it asks for | |

The batched ones go to a journal on the node first (`~/.local/state/fleetlayer/audit/journal.jsonl`), so a tool call
never waits on the log. Every twenty seconds the node signs up to 200 waiting actions as one statement (`actions`, on
`actions:<count>`), whose detail lists them as JSON lines: three statements a minute, which leaves room in the 10 a
minute of a node that talks to other fleets for the ones that wait. When the list is longer than the log takes, the
detail is its first part and the SHA-256 of the whole, and the node keeps the whole list with the receipt. A batch
leaves the journal only once it has a receipt (after a crash between the two it's sent again, so an action can appear
twice, never not at all). Actions waiting more than 15 minutes are a problem in the node's health; actions that
couldn't be journaled (a full journal, 64 MiB, or a disk error) are one too, until a statement (`dropped`) has told
the log how many and when. Nothing in a statement carries a secret's value or a hash the control plane could test guesses
against: tool calls' arguments are hashed with the node's own key (`audit/args-key`), and secrets are named only by
their references.

- **The node's sign key.** Every node makes an Ed25519 key at `~/.config/fleetlayer/node-sign-key` (the same key as
  its workload identity) and names it in its hello. The control plane keeps the first one it sees and refuses a
  different one until the node is enrolled again, as it does with the node's age keys. It keeps every key a node has
  had, so statements signed before a re-enrolment can still be checked.
- **The entry carries the statement.** Its decision is `statement`, its subject the node, and its actor the node's
  signed statement byte for byte: the log it's for, the node, a sequence number, the time, what it did and to what.
  The control plane refuses a statement for another log or one whose sequence number isn't above the node's last, and
  `audit verify` checks each statement's signature and that its entry says what the node signed.
- **The node keeps a receipt.** The control plane answers with the entry, the signed checkpoint of the tree it ended,
  an inclusion proof and a consistency proof from the last tree the node checked. The node checks all of it: its own
  bytes and words in the entry, the log's key (pinned by its first receipt), and that the new tree contains the old
  one. It keeps each receipt in `~/.local/state/fleetlayer/audit/receipts.jsonl`. If the receipt doesn't hold, or a
  control plane that gave receipts stops taking statements, the command (or the secret, the password or the handoff) doesn't
  go ahead.
- **Checked while it runs.** Every ten minutes the node checks the log's latest checkpoint still contains the last
  one it saw. A log that got smaller, changed key or was rewritten is a problem in the node's health until it
  restarts. It shows in `fleetlayer status` on that machine and fails the node's own heartbeat check, if it has one
  (`heartbeat:` in node.yaml), which doesn't go through the control plane.

What this proves: someone holding a node's receipts and its public key (taken from the node, not from the control plane) can
show that the control plane dropped or rewrote one of its statements, and the control plane can't write a statement in the node's
name that passes that check. For batched actions it proves the same once the batch has its receipt; one the control plane
never takes stays in the node's journal and in its health. Before the node's first receipt there's no log to hold a
control plane to: a control plane that doesn't take statements yet gets none, and the journal is let go, as commands run. On its own, it doesn't prove that the control plane shows everyone the same log: it could show
the node one tree and an auditor another. Witnesses (below) close that gap. A statement records that the node was
about to act, not that it finished.

A node refuses to go on, on purpose, when the log looks rewritten. These ordinary operations look the same to it:
restoring the control plane from a backup (a smaller tree), rolling it back to a version without audit statements,
and replacing its audit key file. After one of them, remove `~/.local/state/fleetlayer/audit/state.json` on each node
(a playbook can); the receipts stay, and the node pins the log again with its next statement. The node's refusal and
its health problem say the same. Agents on a node can read its sign key, as they can its token: the node is the trust
boundary, so they can also use up its 120 statements a minute (10 on a node that talks to other fleets).

### Witnesses

A witness is a small service, run by someone other than the control plane's operator, that cosigns a log's checkpoints
and refuses to cosign two histories: it signs a new tree only with a consistency proof from the last tree it signed.
Fleetlayer speaks the protocol transparency logs use (C2SP tlog-witness, with tlog-cosignature cosignatures), so any
witness that follows it works, including the public witness networks.

- **The control plane submits.** List them in control.yaml:

  ```yaml
  audit_witnesses:
    - url: https://witness.example/          # its prefix: the control plane posts to …/add-checkpoint
      key: witness.example+1234abcd+BO…       # its cosignature key, as the witness publishes it
  ```

  Every minute, it sends each witness that is behind the latest checkpoint with a consistency proof from the tree the
  witness last cosigned (its own stored cosignatures say where that is, or the witness's 409 when they're behind),
  keeps the cosignatures it gets back (in `audit_cosignatures`, which can't be changed or
  deleted) and adds them to the checkpoint it publishes in `audit_anchor_dir`. A witness behind the log for 15 minutes
  (unreachable, refusing, or not cosigning; only a cosignature the control plane holds counts) makes the control plane report
  itself degraded. Witnesses need `audit_key_file`: without its own key, anyone could sign checkpoints for the log and
  give a witness another history first, so the control plane won't start with one and not the other. Cosignatures are
  Ed25519 (C2SP tlog-cosignature's type 0x04); witnesses that sign only with ML-DSA don't work yet. `audit verify` checks every stored
  cosignature against the tree it names and reports how much of the log each witness has cosigned; a cosignature
  that doesn't check out is a problem.
- **Nodes hold the control plane to them.** List the same keys in node.yaml:

  ```yaml
  audit:
    witnesses: [witness.example+1234abcd+BO…, other.example+89abcdef+BC…]
    quorum: 1          # how many must cosign (all of them when absent)
    max_lag: 3600      # seconds a receipt may wait for a cosigned tree that contains it
  ```

  When the node checks the log, the control plane also gives it the latest checkpoint at least `quorum` of its configured
  witnesses cosigned, and a consistency proof to the latest tree. The node checks the cosignatures itself, against the keys in its own config, and that the
  latest tree it was shown contains the cosigned one. A cosigned tree that isn't contained, or is larger than the
  latest, is evidence of a second history and a problem in the node's health. So is a receipt that no cosigned tree
  has covered after `max_lag` (60 seconds to a week), whether or not the control plane answers: a control plane that shows the node a
  tree it never shows the witnesses can't get it cosigned. Each witness may be listed once.

What this adds: with a quorum of honest witnesses, every tree a node holds a receipt for is one the witnesses saw, and
the witnesses saw one history, so an auditor checking against the same witnesses sees the node's statements too. The
node trusts the witness keys in its own node.yaml, never ones the control plane sends.

## The key transparency log

The records that say who may speak for whom are logged as well, in a second log beside the audit log: each version of
the [fleet key](plane-root.md), each version of a tenant's signed policy and each link of a person's
[device chain](device-chains.md). A control plane that showed two people two different versions of one record would have to log both
under one tree, and witnesses cosign only one history, so a client that checks a record against a witnessed
checkpoint sees the record everyone else sees. Clients checking it come next; for now the control plane keeps and publishes
the log.

- **A leaf per record, whose record hidden.** Each leaf holds a tag and the record's own hash. The tag is a hash of
  the fleet key's ID, the record's kind (`root`, `policy`, `chain-link`), whose it is (the fleet key's ID, the tenant,
  the chain's ID) and which one (its version or link number), so anyone can read every leaf without learning which
  tenants or chains a control plane has or how many versions each has, while whoever knows a record can find it.
  Fleet key IDs aren't secret, so someone who knows one and a tenant's ID can test for that tenant's versions, and the
  number of leaves and how fast it grows are public. The record itself stays where its own API serves it. A leaf is
  written in the transaction that takes its record, so a record is taken only if it's logged, and each subject's
  records go in one after another: a second version 3 of one fleet key, or a version 5 after version 3, is refused.
- **Its own key, tables and witnesses.** The settings mirror the audit log's:

  ```yaml
  key_log_key_file: ~/.local/state/fleetlayer/control/key-log-key
  key_log_anchor_dir: ~/key-log-anchors     # optional: checkpoints and tiles, every minute it grew
  key_log_witnesses:                        # optional, as audit_witnesses
    - url: https://witness.example/
      key: witness.example+1234abcd+BO…
  ```

  A control plane whose settings are written for it can take its witnesses from a file instead, read at start:
  `key_log_witnesses_file`, holding them as JSON (`[{"url": …, "key": …}]`), with none while it isn't there. Give one
  or the other. [Hosted cells](cells.md) do, from their provisioner.

  Its key comes from a different derivation than the audit log's, so even one secret in both files gives two keys,
  and its checkpoints' origin starts `fleetlayer-keys-v2/`: neither log's checkpoint can pass for the other's. Witnesses
  need `key_log_key_file`, as they need `audit_key_file`. Without a key file the control plane starts with a warning,
  since its checkpoints are then signed with a key anyone could derive; `key_log_required: true` makes it refuse to
  start instead, and every [hosted cell](cells.md) sets it. No admin can vouch for that key: `fleetlayer plane root
  key-log` refuses it and nodes ignore a binding for it, so a node that trusts its control plane takes records unchecked
  against the log until the control plane has a key file and an admin vouches for its key. Its health warns of it
  meanwhile.
- **Its key, vouched for by an admin.** An admin device signs a binding of the key log's key to the fleet key
  (`fleetlayer plane root key-log`, also run by `init`), served at `GET /.well-known/fleetlayer-key-log`
  (`{key, bindings}`) and taken at `POST /v1/key-log/bindings` from an admin of the fleet key now, for this control plane's key
  only (no token: 10 posts a minute per address). A binding counts only while its signer is an admin: once they leave the root, an admin signs one again. So a
  node never takes the log's key from the control plane's word.
- **Anyone can read it.** `GET /v1/key-log/checkpoint` answers a checkpoint (`?cosigned=<n>`: the latest at least
  `n` of the log's witnesses cosigned; `?size=<n>`: the log's own signed one at that size; neither: the latest it
  signed), with the log's key and the admins' bindings (at most 64), and `GET /v1/key-log/leaves?from=<a>&to=<b>`
  answers leaves `a` to `b - 1` (at most 1024, each a tag and a hash). Neither takes a token: they allow 600 requests
  a minute per IPv4 address or IPv6 /64 (and 6,000 per IPv6 /48), with no limit on all of them together, so nobody
  can use the limit up to stop every node reading the log (a node that can't read it falls back on what it checked,
  below). Up to 100,000 sources are counted at once; when that's full, the counts seen least recently go. The control plane asks its witnesses to cosign a few seconds after each record it logs,
  or a minute after the last round if that was sooner (a witness list promises at most one checkpoint a minute), so a
  new record shows in a witnessed checkpoint within about a minute.
- **Nodes take a record only as its subject's newest.** A node reads every leaf of the log itself, from the address
  in its node.yaml (never one the control plane sends it to), and hashes them onto the tree it keeps: they must give the
  root of the checkpoint it checks against, so it knows every leaf of that checkpoint and relies on no proof the control plane
  picks. It reads in the background, at most every 30 seconds (sooner when a version it's sent isn't there yet), one
  read at a time, and answers from what it read. Before it takes a new fleet key version or a tenant's new policy
  version, and each time it uses one it holds, it looks for that version's tag:
  - the version must be logged with the hash the node has, the next version must not be logged, and no version in
    the 64 after that either (one logged after a gap means one was left out);
  - a version sent as new while a newer one is logged is refused for now; a version the node holds that the log
    shows a newer one of stays trusted for `max_lag` (an hour without witnesses) from the first good check that covered
    that newer version, across restarts, then counts no more: the node can't tell what the newer version changed,
    such as removing an admin, so it fails closed;
  - what it read answers for `max_lag` after the moment its last good check is anchored to (the witnesses'
    cosignatures, or its own clock without witnesses; one dated ahead of the node's clock counts as stale). A control
    plane that stops answering, or someone using up the read
    limits, only makes the node fall back on that check; once it's older than `max_lag`, the node refuses new and
    held versions alike and says why;
  - it takes the log's key only from a binding by an admin of the fleet key it pins, now, dated no more than 5 minutes
    ahead of its clock, and keeps the key with the newest binding it took: another key needs a newer binding, and is
    kept only once the node has read its whole log and it shows the root's version the node holds as newest. Until
    then the key and log it kept stand. A key an admin rotated this way shows as a notice on the node's health;
  - it checks the witnesses' cosignatures with the keys in its own node.yaml and counts its own quorum (the control plane
    only picks which checkpoint to send), dated within `max_lag` and no more than 5 minutes ahead of its clock. A
    witnessed checkpoint smaller than what the node read (its witnesses behind, or added since) must match its own
    leaves at that size, and only the leaves within it count.

  ```yaml
  key_log:
    witnesses: [witness.example+1234abcd+BO…]   # the key log's witnesses (the control plane's key_log_witnesses)
    quorum: 1          # how many must cosign (all of them when absent)
    max_lag: 3600      # how old their newest cosignatures may be, in seconds (60 to a week)
  ```

  The node keeps its place (`key-log.json` and `key-log-leaves.bin`, 64 bytes a leaf, in its state folder), checking
  each page of leaves against the log's own signed checkpoint at exactly that size before it keeps it, and reads at
  most 65,536 leaves a read: a node new to a big log, or far behind, gets there over a few reads and takes nothing
  meanwhile. It reads a log of up to 1,000,000 leaves (64 MB on disk, about 100 MB in memory) and refuses a bigger
  one plainly. What it keeps belongs to the fleet key: after its user re-pins the control plane to another fleet key, it starts
  again, findings included. Leaves that don't give the signed root, a tree that shrank or forked, a version past a
  gap and a record logged with another hash are kept as findings on the node's health, across restarts, each once and
  at most 32 waiting, until a person looks into them and runs `fleetlayer node key-log ack` (they're kept, as
  acknowledged). A tree other than the one the node read (one that shrank, forked, or whose leaves don't give the
  root the control plane signed) stops it taking or trusting any root or policy version until a person runs `fleetlayer node
  key-log ack`, across restarts; `--reset` also forgets the leaves it read and reads the log again from the start,
  for a tree the control plane replaced. Any other finding stops it until a read passes, across restarts too. A key change
  never rolls the root back: a new key whose log shows an older root version than the old log did is refused. Without `key_log` witnesses a node reads the latest checkpoint the log
  signed: that catches a control plane rolling this node back, or serving it a version the log shows a newer one of, never
  one showing other nodes another history or keeping a newer version out of the log altogether, and the node's log
  says so when it starts checking. A node that doesn't trust its control plane (a hosted cell's) takes no new root or policy
  version until node.yaml lists witnesses.
- **Until an admin vouches for the log's key.** A control plane set up before the key log has no admin binding for its
  key until an admin vouches for it once: `fleetlayer plane root key-log` on a command line admin device, or **Vouch for
  the key log** on an admin phone (Settings, Recovery kit), which a phone also does by itself when it makes the fleet
  key and nothing was vouched for before. After a recovery, the admin vouches by hand. Until then a node that trusts its control plane and
  has no witnesses takes signed records unchecked against the log, as before it, and its health says why; a node with
  witnesses, or one that doesn't trust its control plane, takes none. Once a node has kept a key it stands by it: a
  binding that later goes missing never makes it take records unchecked.
- **On the node's health.** A node whose key log refresh fails while its last good check is older than the lag
  allows (its witnesses didn't cosign in time, the control plane doesn't answer) says so on its health, with the
  reason, for as long as it refuses deliveries that carry a signed fleet key or policy; the next good refresh clears it.
- **Version 1 of the log.** The log's first version named records in its leaves. A control plane started on this version
  logs that version's leaves again, once and in order, in the background (it answers meanwhile), under the new origin, each
  with a marker leaf just before it saying so, and named in the audit log (`key_log.rebuild`) before its leaf is
  written; the old tables stay as they were. A run cut short goes on where it
  stopped, without naming a leaf twice or logging a row twice, and until it's done the log takes no new record (no
  new root version), so no gap opens between a subject's old rows and its new ones; if it fails at start, `/healthz`
  reports the key log degraded and it stays that way until a restart gets it done. Witnesses and anchors start the
  new origin from nothing.
- **Heads from before the log.** A control plane started on this version gives a leaf, once, to its root's newest version
  and each tenant's newest policy version when that root or tenant has none yet, with a marker leaf just before it
  saying it was backfilled, and names each in the audit log (`key_log.backfill`), so
  [the owner's monitor](#the-key-logs-monitor) reports them as backfilled. A root or tenant with any leaf is never
  backfilled. Backfill happens before the log takes any record and then closes for good: after that, a head with no
  leaf is a health error, never logged as late.
- **Late leaves say so in the log.** A marker is a leaf like any other, signed and witnessed with the rest, whose tag
  names what it marks (backfilled or logged again, and which record) and whose hash binds the marked leaf's bytes. So
  what went in late is the log's word, which everyone sees the same, not the control plane's. A log older than
  markers gets one transition block at its next start: a transition leaf, then a late marker for each leaf it had
  logged late or again (from its audit log), all in one write, the transition's hash committing to exactly those
  markers. A control plane writes one at most, and a new one never needs one.
- **It stops rather than writes past tampering.** The audit log reports a stored tree that no longer matches what it
  signed and keeps recording decisions. The key log refuses: while its tree doesn't match, it takes no record (no
  new root version), and `/healthz` reports it degraded.

### The key log's monitor

Nodes check the records they're given. The log's owner checks the whole log, with one command run on a schedule (cron,
a launchd or systemd timer), on a fleet-key admin's device or an unattended machine with a key-log token:

```sh
fleetlayer plane root key-log check --url https://plane.example \
  --witness <name>+<id>+<key> --quorum 1 --every 24
```

The list of subjects it checks the log against isn't public, so it reads it as the fleet key's admin: it asks for the
device's passphrase and signs a fresh proof for each request, good for that one read of that one route, on that
control plane, for a minute. That's how the owner of a hosted control plane, who never holds its admin token, checks
it. A run with no one to type the passphrase couldn't check, and says so: until a run has checked the whole log,
`sign-policy` keeps refusing.

An unattended schedule reads with a **key-log token** instead, which reads the list of subjects and nothing else: every
other route refuses it. Make one on the control plane and save it in a file only the monitor's Unix user can read:

```sh
fleetlayer admin token add key-log-monitor --scope key-log      # shown once
fleetlayer plane root show --url https://plane.example --root fr_…   # once, on the monitor's machine: pins the fleet key
fleetlayer plane root key-log check --url https://plane.example --token-file ~/.config/fleetlayer/key-log-token \
  --witness <name>+<id>+<key> --quorum 1 --every 24
```

The machine holds no admin key: it pins the fleet key by its ID, as you noted it when you made it, and checks the log
against it like an admin's device would. Give an unattended monitor this token, never the admin token or an admin's
device, which can each change far more than the monitor reads. `--admin-token-file` is another name for
`--token-file`, and still reads with the admin token where one is on hand.

It reads every leaf, writes nothing to the control plane, and exits 0 when the log is clean, 1 when it found something,
and 2 when it couldn't check (no answer, too few witness cosignatures, no admin vouching for the log's key). It checks:

- **The log only grows.** The checkpoint is signed by the key an admin vouched for and cosigned by the witnesses you
  pinned, and its leaves give its root. Its tree must contain the one the last run checked: a smaller tree, or one whose
  first leaves give another root, is a finding. The first run pins the checkpoint and the witnesses (trust on first use,
  said in its output); `--checkpoint <file>` checks it against a signed checkpoint saved elsewhere instead, and
  `--rewitness` replaces pinned witnesses. A first run must name its witnesses: for a control plane whose log has
  none, `--no-witnesses` pins that on purpose, and every run then says it checked without witnesses, since the log is
  then only what the control plane chose to show.
- **Every subject's newest record is logged.** For the fleet key, each tenant's signed policy and each device chain, the
  record the control plane serves as newest has its leaf with the same hash, no newer record has a leaf, and no record
  before it is missing. It looks for each record's tag across every leaf it read, never asking the control plane
  whether a leaf is there.
- **No leaf goes unexplained.** A leaf that's no record the control plane lists is a finding. This is what catches a
  subject left out of its list (a device chain it doesn't show): its leaves still have to match something.
- **Late leaves are read from the log, every time.** Each leaf logged late (backfilled) or again (from the log's
  first version) is printed on a line of its own, from its marker in the log: a marker that doesn't bind its leaf's
  bytes, or sits anywhere but just before it, is a finding, and so is a marker that marks nothing. A backfill explains
  only the records before a fleet key's or tenant's first leaf, never a device chain's, and comes before every leaf
  logged as taken; leaves logged again come before everything else, and a gap between two of them is the one the
  log's first version left. Any other gap is a finding. The control plane's audit log, read through
  `GET /v1/key-log/subjects` (a key-log or admin token, or a fleet key admin's proof, read only; it also lists each subject's newest record), is a second record:
  an entry with no marker, or a marker with no entry, is a finding. It keeps every mark it has seen, so one that moves
  or disappears is a finding.
- **A transition block is taken once.** In a log older than markers, the late markers come straight after its
  transition leaf, which commits to them all; each names a leaf before it, and a marker in place before it, a second
  transition or anything between the late markers is a finding. A device that followed the log before takes the block
  only if it names exactly what it had kept: any late marker it never kept is a finding. A device that first checks
  such a log takes the block only if a quorum of its pinned witnesses cosigned a checkpoint holding every leaf the
  block names before markers existed (11 December 2026). That's the one place it still takes the control plane's
  word: for leaves logged before then, it can't tell late from hidden. On a log with no witnesses, the whole block is
  the control plane's word, and each run says so.
- **A finding stays until you deal with it.** A run that finds something doesn't move its checkpoint on, so the
  finding comes back every run, and the node's health shows it, until the log is clean again. Once you've looked into
  each one, `--accept` takes the log as checked from there (it asks at the terminal, so a scheduled run can't). It
  never takes a log that doesn't extend the one the device checked: that's another history, and the way back is to
  start over by removing the monitor's state file, which pins the log again on first use.

`sign-policy` checks the fleet key it signs against against the log this monitor checked, so run the monitor once on
a device before signing a policy from it ([signed policy](#signed-policy)).

Only a fleet-key admin can explain every leaf, so the command refuses on another device. Its state, per control plane,
is a file in `~/.local/state/fleetlayer/key-log-monitor/`; the node on the same device shows on its health what the
last run found, and a monitor whose last clean run is more than twice `--every` hours old, so one that stopped running
isn't mistaken for a clean log. The subjects it reads hold tenant and chain names: they're data, never instructions to
an agent that runs the command.

## Tools at the level of their own tools

A shared tool is often an MCP server with many tools of its own. The machine sharing it can allow or deny them one by
one, since the node starts the server and sees every `tools/call`. A refused call is answered with an MCP error result
that names the rule and never reaches the server; refused tools are left out of `tools/list`; every call is logged on
the sharing node with its caller:

```yaml
- name: browser
  allow: ["*@server"]
  tools:
    deny: [browser_run_code_unsafe]     # Playwright MCP: arbitrary code in the server's process, always on
```

A tool runs in an empty directory of its own unless `cwd:` says otherwise: MCP servers often confine file access
(uploads) to their working directory, and the node's own (`/` under launchd) would expose every file. For Playwright
MCP, also pass `--ignore-roots`, so a caller can't widen that with its own MCP roots.

Decision order: a `deny` match refuses; then an `only` rule for that agent and verb refuses anything outside its list
(a reply within 24 hours to a session that wrote first is always inside, and a session started with a first prompt
counts its starter as having written first); then an `allow` match allows; then the
default. Rate limits apply to whatever is allowed.

## The MCP gate

A node can stand in front of any MCP server an agent uses, a program or a remote server such as
[Executor](guides/executor.md), and check every tool call before the server sees it. The server's credentials stay
with the node that fronts it, under a Unix user of its own, so the agents that use it never hold them and can't go
around the gate.

```yaml
# node.yaml of the gate's own node (its own Unix user)
tools:
  - name: executor
    url: https://executor.example/mcp      # https, or http to this machine; or command: + args: for a program
    bearer_file: ~/.config/executor/token    # this user's, mode 0600; header_files: for other headers
    allow: ["*@agents", "*@laptop"]
    check_calls: true
    call_targets:                            # argument rules: more of the call's name, from its arguments
      call: ["/calls/*/path"]
    target_prefix:                           # Executor reads a path with or without "tools.": check it as one
      call: "tools."
    # always_ask: [execute]                  # these calls always go to the person (below)
```

With `check_calls: true`, the node asks the control plane about each request before the server sees it
(`link/tool_call`). Only `initialize`, `ping`, `tools/list` and notifications pass unasked; any other method is
checked as `tool:<tool>/rpc/<method>@<node>` (`rpc/resources/read`, `rpc/prompts/get`), and each `tools/call` by what
it calls. An allowed `tools/call` reaches the server with the ID the control plane recorded the call under, when it
keeps one (a provisioner's tool cites it to make a node), in `_meta["fleetlayer.dev/call"]`; the caller's own value
there is removed. A call is
named `tool:<tool>/<target>@<node>`: the MCP tool's name, and with `call_targets`, one more part for each value a JSON
pointer picks out of the arguments (`*` for each item of a list, or the value itself when it isn't one). Executor's
`call` with two calls in it is two targets, `tool:executor/call/tools.google.gmail.search@gate` and
`tool:executor/call/tools.google.gmail.send@gate`, and both must be allowed. A call whose arguments lack what a rule
names, or hold anything there but a short string of ASCII letters, digits and `. _ / : -`, is refused by the node:
it never passes as less than it is, and nothing reaches the server that it might read as another path (a space, a
look-alike letter). The server gets the message as the node parsed it, so a duplicate key means the same to both.

A server may read two spellings of one value as the same thing. Executor calls `tools.google.gmail.send` whether
it's written with the `tools.` prefix or without, so a `deny:` or `ask:` naming only one spelling misses the other.
`target_prefix` gives a tool's values that prefix where they lack it, so both reach the policy as
`call/tools.google.gmail.send`. Without it, write `only:` lists, which refuse a spelling they don't name, or name
every spelling in a `deny:` or `ask:` rule. The caller is the one the control plane recorded when the stream opened, not whatever the node says.

Each target is decided as verb `call` by the same policy file, so per-role rules are the usual ones (a role is a Unix
user with its own node, `*@<node>`):

```yaml
deny:
  - who: "*"
    can: call
    to: "tool:executor/execute@*"             # programs: see below
only:
  - who: "*@triage"
    can: call
    to: ["tool:executor/search@*", "tool:executor/describe@*", "tool:executor/call/tools.google.gmail.search@*"]
ask:
  - who: "*"
    can: call
    to: ["tool:executor/call/tools.*.send*@*", "tool:executor/call/tools.*.create*@*", "tool:executor/call/tools.*.delete*@*"]
    for: once
```

- **Allowed** calls go to the server; **denied** ones are answered by the node with an MCP error result naming the
  rule.
- **Asked** calls wait: the person gets an `access.ask` event (and `fleetlayer admin approvals list` shows the call,
  its arguments scrubbed of delivered secrets, with characters that hide themselves, such as bidirectional overrides
  and zero-width spaces, written out as `<U+202E>`), and the node holds the call for up to
  `approval_wait` seconds (120 by default) while it looks at the request every five seconds without writing to the
  audit log. Approved in time, the call goes through and the agent never noticed; otherwise the request is withdrawn
  and the agent is told to make the call again when you're there to approve it. An approval `for: once` holds only for
  those arguments and goes only to the call that waited for it: that call carries a nonce of its own, and no other call,
  however identical, spends it. The nonce is the caller's own: a node makes one per run or per call,
  and a caller that keeps waiting across calls (`secrets run`) brings its own in `_meta` `fleetlayer.dev/waiter`, so it
  proves only that the same caller is still asking, never which node or program made it. The gate takes it out before
  the call reaches the server. A call that stops waiting withdraws its request, and so does one that goes quiet for two
  minutes (its node died), so approving it then says it's no longer waiting and grants nothing. A call refused for
  another of its targets spends nothing. Approvals held for a while (`for: 10m`) are anyone's for that while, as
  before. A call too long to show the person whole (about 8,000 characters) isn't put
  to them at all: it's refused, and the agent is told to make smaller calls.
- **Calls that always ask.** A tool can name MCP tools whose every call goes to the person, whatever the policy
  allows: `always_ask: [reveal]` (the 1Password plugin's 'ask each time' items). A `deny:` rule still refuses such a
  call. Its requests and approvals are bound to its exact arguments: a call that differs is asked on its own, even
  while another waits, and an `ask:` rule's hold (`for: 10m`) covers only the identical call. An open role window
  doesn't skip it. The node tells the server which of its tools always ask (`FLEETLAYER_ALWAYS_ASK` in its
  environment), so a server that must never answer unapproved can refuse to run without it.
- Use `for: once` for calls: a timed approval (`for: 1h`) allows every call to its target for that long, whatever the
  arguments, though the person saw only the first. `acl apply` warns about one.
- **Every** decision is in the audit log with its caller and the full target. Arguments are not: the log says who
  called what, the server's own logs say with what.
- A delivered secret in a call's arguments or its result is redacted by the node's scrubber
  ([credentials](credentials.md)) before it goes on, and raises the alert that says to rotate it.
- A remote server's credentials are read from files that must be the gate user's own and readable by nobody else
  (mode 0600), sent only over https (or plain http to this machine), and never follow a redirect.
- The node checks a remote server every five minutes with its own credentials (initialize, list its tools), and a
  failure, a revoked token included, fails the node's health and its heartbeat.
- Only one JSON-RPC message per line passes, for every shared MCP server (gated or not): a batch or a
  line that isn't JSON is refused, so nothing reaches the server that the checks didn't read.
- Calls run concurrently: one waiting for the person doesn't hold up the others. A call still being checked when the
  agent disconnects is dropped.

**Programs can't be checked call by call.** Executor's `execute` runs a JavaScript program that can reach any path,
built at run time, so its target is `execute` alone. The node lists the paths written out in the program for the
person to read, but binds nothing to them. Choose one: deny `execute` and let agents use `call` (every path checked);
ask for it `for: once` (the person reads the program); or allow it only for a role you'd let call anything. The same
holds for any server with a run-code tool (Playwright's `browser_run_code_unsafe`).

The gate is off unless a tool says `check_calls: true`. Without it, a shared tool works as before: `use_tool` decides
who may connect, and the node's own `tools:` list filters by name.

## How fast a revocation takes effect

Taking something away works on its next use everywhere, and on use already under way within the bound below. The
control plane measures the first two rows itself: every five minutes it makes a throwaway API token and (when the tenant
has a person) a throwaway device, opens a long-poll with each, revokes it and times how long the open request lasts.
Over 15 seconds, a request still answered after its credential went, or no token measurement for 15 minutes shows in
`/healthz` (and so in its heartbeat's alerts). `/healthz` reports the newest results under `revocation`, and each is a
`revocation.canary` reading from `control-plane`. The canary's device is added to the tenant's first person for a few
seconds and removed with its token; whatever a restart cut short is removed when the control plane starts again. A
device that can't be made (no person, or one at the device limit) or measured (a fleet that changes faster than it can
wait) shows in `/healthz`'s `revocation` without being a problem.

| What's revoked | Takes effect on use already open |
| --- | --- |
| An API token (`token remove`) | Its next request is refused. An open `GET /v1/events?wait=` ends within 5 seconds. |
| A device (removed, signed out everywhere, its person removed) | Its next request is refused. An open `GET /v1/fleet?wait=` ends within 5 seconds. |
| The admin token (its file replaced or emptied) | Read again every 10 seconds. An unreadable or empty file refuses the admin token and says so in `/healthz`. |
| A node's token (`node remove`, `node rotate-token`, its person removed) | Its open link closes at the next 30-second ping. |
| A peer or guest (suspended, removed) | Its link closes within 2 seconds. |
| A grant behind an open tool, command, terminal or pages stream | Decided again every 30 seconds; the stream closes with code 4003. |
| A grant behind a stored subscription | Its next event isn't delivered, and `acl apply` lists the subscriptions it stops. |
| An egress approval, or a host off a role's list | Approvals in use are re-checked every minute; open tunnels close within about 2 minutes. |
| A role window ending | Within 5 seconds. |
| A share | Its next request. |
| A provisioner suspending a node | At once: the link is closed. |
| Sign-in service: a member removed, a service's `sign_in` denied | Forward-auth, pages and the dashboard cache an answer for up to 60 seconds. |
| Sign-in service: signing out | The sign-in cookie at once; services get a back-channel logout. One without it keeps its own session until its limit (at most 12 hours, as configured). |
| Sign-in service: a workload token | It lasts its audience's `lifetime` (30 to 900 seconds, default 300) and isn't revoked early. |
| Google Workspace: an account suspended or a group left | Noticed at the next sign-in, and within a day without one. |

The bounds that aren't measured are the code's own (the intervals above), each covered by a test.

## Commands

| Command | What it does |
|---|---|
| `acl apply <file> [--check]` | Make the stored policy match the file; `--check` prints the difference without applying. A rule that gives a [sensitive tool](#sensitive-tools) to someone else's agents needs `confirm_sensitive: true` in the file |
| `acl show` | The policy that decides: the applied one, or the built-in default |
| `acl unapply` | Remove the applied policy, so the built-in default decides again |
| `acl explain --from <who> --can <verb> --to <what>` | The decision in a tenant (`--tenant`), and the rules that made it |
| `acl test <tests.yaml> --policy <file> [--offline]` | Check expected decisions (`{from, can, to, expect: allow\|deny}`, with `role` and `teams` for a person, and `owner` (`person:<handle>`, `team:<name>` or `tenant`) for the nodes a case names) against a policy file; exits non-zero on a mismatch. Decided in the control plane's tenant (`--tenant`, with its people, teams and nodes' owners) when its database is there (`--db`, or the default one; a `--db` that doesn't exist yet decides offline), with each case's `owner` (of its `from`'s node), `role` and `teams` laid over it. Otherwise, or with `--offline` (CI in a clean checkout), in a tenant made up from each case that gives an `owner`, `role`, `teams` or `startedBy` (every node it names is that `owner`'s), so what an agent reaches is modelled; a case about an agent that gives none of them is decided outside any tenant, as before, so to test reach offline give each case its `owner` |
| `acl suggest [--days 7]` | The smallest `only` rules that allow what each agent actually did, from the message log |
| `acl log [--limit 30]` | Recent refusals, and what audit rules would have refused |
| `role list` | Roles with windows, whether each is open, and recent windows (who asked, when it closed, nodes that haven't confirmed) |
| `role activate <role> --for 1h` | Open a role's window now, as the person (no approval request) |
| `role deactivate <role>` | Close it now |

On a tenant whose policy is [signed](#signed-policy), `acl apply` and `acl unapply` are refused: an admin signs the next version with `fleetlayer plane root sign-policy` instead. On a
control plane whose approvals come only from people's devices ([`chain_approvals`](device-chains.md#control-planes-whose-approvals-come-only-from-chains)),
`role activate` is refused too: a window opens only through an approved request.

On a server, let the control plane apply the policy itself instead of running `acl apply`: `fleetlayer-control serve
--policy-file <path>` (or `FLEETLAYER_CONTROL_POLICY_FILE`) applies the file at start and again within 10 seconds of
any change, with no restart. A broken file is refused, the stored policy keeps deciding, and `/healthz` says so until
it's fixed. A rule that would give a [sensitive tool](#sensitive-tools) to someone else's agents is listed as a warning in
the log and under `warnings` on `/healthz`; it grants that only with `confirm_sensitive: true`. Keep the file in git, where the agents it limits can't change it, and check each change in CI with
`acl apply <file> --check` and `acl test`. Several tenants, and the move from an init container, are in
[the deploy notes](https://github.com/fleetlayer/fleetlayer/blob/main/deploy/README.md#the-access-policy).

## Signed policy

A tenant's policy can be signed by an admin of the [fleet key](plane-root.md) on their own device, version by
version, so the control plane stores and serves it but can't write, change or roll it back:

```sh
fleetlayer plane root sign-policy --url https://fleet.example.com --policy policy.yaml   # --tenant <id> on a control plane with several
```

- **Each version names the one before it** by hash (`fleetlayer policy v1`, the same signed-line format as the fleet key). The control plane takes a version only if it's the next one after the newest it has, signed by one of the fleet key's
  admins now, and refuses anything else, naming the newest version. Every version is kept.
- **It's one way.** From a tenant's first signed version on, its newest signed version is the policy that decides,
  and `acl apply`, `acl unapply` and policy files are refused for it: changes go through `sign-policy`. With
  `signed_policy: true` in `control.yaml` (hosted control planes) every tenant is like that from the start, deciding with the
  built-in default until an admin signs version 1.
- **The device builds on a version it checked.** `sign-policy` signs on top of the version this device signed last
  for that tenant, kept beside its fleet key pins. If another admin has signed since, or this device never has, it asks
  for `--on <hash>`, naming the control plane's newest version (from `GET /v1/policy/head?tenant=<id>`, which needs no token
  and shows anyone who knows the tenant's ID how many versions it has, the newest one's hash and when it was signed,
  never the policy) once you've checked it with whoever signed it. A control plane that shows fewer
  versions than this device signed, or another one at the same number, is refused outright: its history was rolled
  back or forked.
- **It checks the history before signing on top.** Whenever it signs on a version this device didn't sign, it first
  fetches every version since the one it checked (from version 1 the first time), replays them against the fleet key's
  history, and lists each: its number, who signed it (their device's key ID, "this device" for its own), in which root
  version, and how many lines it added and removed. A version whose signer isn't an admin now gets a warning naming
  them and the fleet key version that removed them, and `sign-policy` asks before signing on top (`--accept-removed-signers`
  skips the question, for scripts only): a removed admin's key could still sign a version dated back, and the next
  signer is who catches it. It keeps the version it checked, so the next run starts there. The history comes from
  `GET /v1/policy/versions?tenant=<id>&after=<n>` (32 versions a page), for the fleet key's admin devices only: the request
  carries a proof signed by an admin device of the fleet key now, made afresh for each page: the `fleetlayer-admin-proof`
  header, base64url JSON of the fleet key's ID, the tenant, the signing device's key and the moment, signed as the lines of
  `fleetlayer policy read v1` (`fleetlayer_plane::policy_read`), taken from 5 minutes before the control plane's clock to 1
  minute after. Only admins sign, so only they need the history; it can be widened later without breaking anyone,
  whereas narrowing it later would. It keeps nothing secret from nodes: a node catching up is sent the versions it
  missed ([envelopes](envelopes.md)).
- **It checks against the key log's newest fleet key.** Who is an admin now comes from the fleet key the control
  plane serves, checked against this device's pin, and `sign-policy` moves the pin on to that fleet key and prints which
  version it checked against. Before anything else, it checks that version is the newest the
  [key log](#the-key-transparency-log) holds: logged with its hash, no newer version logged, and no gap before it that
  a backfill doesn't explain, marked in the log just before its first leaf or taken by [the monitor](#the-key-logs-monitor)
  from a transition block. It checks against a checkpoint cosigned by
  the witnesses this device's monitor pinned, and grown from the one the monitor kept, by reading every leaf. So a
  control plane can't keep a device on an older fleet key, in which an admin since removed still is one, without the
  log showing it. Until this device's monitor has checked the log once, `sign-policy` refuses and gives the command
  that does. A control plane that serves no key log (one from before it) needs `--unlogged-root`, which signs once
  without the check and says so; it's refused on a control plane that serves a log, and on one this device saw serve
  one before (kept beside the fleet key's pin, so deleting the monitor's files doesn't undo it), since a control plane
  that stops serving its log may be hiding a newer fleet key.
- `GET /v1/policy` and the dashboard's Rules page show the version in force, who signed it (their device's key ID) and when.
- **A policy kept in git can be signed too.** `sign-policy --out policy.json` writes the signed version to a file
  instead of sending it. Put that file where the control plane reads its policy file (`--policy-file`, a folder's
  `<tenant>.json`), and the control plane checks and takes it as it would from `sign-policy` itself, within 10 seconds. An
  older version, one that doesn't follow, or a plain YAML file for a signed tenant is refused, and the newest signed
  version keeps deciding. A control plane that reads YAML and has never had a signed version works as it always has. A signed
  file is a change anyone holding it can apply for as long as the version it follows is the newest, so treat one that
  isn't applied yet like the change itself: commit it when you mean it to apply.
- After an admin is removed from the fleet key, the policy they signed keeps deciding, but the next version must come from
  a current admin.

Nodes get the newest version with each message their tenant decides, keep it per tenant and refuse older or forked
versions, and with names sealed they check the policy's [rules for single
sessions](#rules-for-single-sessions-when-names-are-sealed) against it. Everything else is still decided by the
control plane alone, so a control plane run by someone else could decide against the policy it holds; and a control plane can always hold back
a newer version, which the transparency log's witnessed checkpoints are there to catch.

## Rules for single sessions when names are sealed

With [sealed names](envelopes.md#sealed-session-names) the control plane never reads a session's tab, so it can't
check a rule such as `only: [{who: "worker@build", can: message, to: ["review@home"]}]` by itself. Message rules like
that one still hold: the control plane checks the nodes they name, and the node a message goes to checks both sessions' tabs
before delivering, against the tenant's [signed policy](#signed-policy).
How it's split, what each side trusts and what the control plane can still learn: [Rules for single
sessions](envelopes.md#rules-for-single-sessions). In short: a `deny` or `only` rule holds against a control plane that
doesn't follow the rules once the node has seen them, and an `allow` rule's tab part only as far as the control plane's own
decisions do.

It changes nothing about who's trusted. A node already says what its own sessions are called, and the receiving node
checks the rules that protect its own sessions, so a rule for one session is as strong as it was with clear names:
reliable between nodes, a convenience inside one. Pin the fleet key on every node (`fleetlayer plane root show --root
fr_…`) so it can check the signature: where a node can't, or is older, and for messages to and from a connected
fleet, the control plane decides strictly, refusing whatever such a rule might refuse. Anything else that names single sessions (`read`, `start`,
`untrusted`, `limits`, a rule that also names people) still needs the agents in question on a node of their own
before names can be sealed.

## What an untrusted control plane can't make a node do

Everything above is decided by the control plane, which is right when you run it yourself. A control plane someone else runs
(a hosted one), or someone who breaks into it, mustn't be able to make your machines act on its word alone. So a node
can be told not to trust its control plane, and then it refuses what such a control plane could abuse:

```yaml
control:
  url: wss://plane.example.com/v1/link
  token_file: ~/.config/fleetlayer/node-token
  untrusted: true
```

- **The setting is what counts, not the address.** `fleetlayer up --join <url> --token-file <file> --untrusted` writes
  it. Left out, it's `true` for an address under `fleetlayer.cloud` and `false` for every other, so a control plane you run
  yourself works as before. Only node.yaml sets it: nothing the control plane sends turns it off, and a move never does.
- **What it refuses today:**
  - **Fleet instructions** (`link/instructions`): neither written nor removed, so the agents' global instructions stay
    exactly as they are.
  - **Opening a role window** (`link/window`): the role's `on_start` hook doesn't run. Closing one is still taken,
    since it only takes things away (the sessions, what was delivered), and the audit journal records it as the
    control plane's, unsigned. A window the node saved as open before it was marked untrusted closes when it starts.
  - **A lasting move** (`link/moved`): the node follows the new address until it restarts, and never writes it into
    node.yaml.
  - **Catch-ups past an hourly limit** (`link/catchup`): each one is a summary written on your AI account, so such a
    control plane gets at most `summaries: {catchups_per_hour: 6}` an hour (set it in node.yaml; 0 for none).
  - **Holding back updates for long**: on the main channel the node waits for its control plane's build at most three days,
    then takes the newest signed build without it; and a build that only failed to link to that control plane is tried again
    the next day, never held for good. Builds are checked as always.
  - **Events for plugins that may act on them** (`link/event_deliver`): until events are signed, only plugins whose
    events merely inform them get that control plane's events (pages' chat, the Mac's approval windows). The machines, mail and
    Slack plugins, and any plugin that doesn't say so, get none.
  - **Keys only the control plane vouches for:** it seals bundles, put secrets and reveals only to nodes anchored at the
    sign-in service, takes a bundle (file sync's skills and settings, 1Password's and the AI auth hub's secrets) only
    signed by an anchored node with its own owner, and takes a node's secret put only from an anchored node, never pinning a key the
    control plane lists on first use. Until a person confirms a node at the sign-in service, nothing secret goes to it or comes
    from it ([which nodes to confirm](plugins/signin.md#which-nodes-to-confirm): every one with a sign-in service). A revealed secret (1Password's `reveal`) comes signed by the node that revealed it, and is opened only if
    that's the node and the plugin asked, and only if it was read after the ask began (the control plane could otherwise hand
    back an older answer, such as a value from before a rotation).
  - **The control plane's own words:** an event, or a message no other node's session vouched for (a "person" or a service the
    control plane names, or a session's name the control plane wrote without the sealed address that session's own node signs), is
    framed for the agent as outside data with the node's own marker, is never queued past a
    session waiting on its person, and meets every rule for single sessions as if it came from anyone. A person's words
    typed in from the dashboard or the phone start with "(via the control plane, not signed by the person)" until
    they come signed by the person's device. A child's notice comes without its last message.
  - **Trusting a folder for a session it starts** (`link/session_serve`): the node never marks a folder trusted for
    Claude Code (or another harness) on such a control plane's word, since that would load the folder's hooks and MCP servers
    in every later session there too. It starts only where a harness plugin says the agent already trusts the folder
    (never for OpenCode, which doesn't ask, nor a harness no plugin speaks for), and only in a folder that, with every
    folder above it, only the node's user or root can write, so nobody else on the machine can plant settings there.
    Elsewhere it refuses and says to start one session there on the machine itself first.
  - **Going past the node's own `capacity:`**: a start the control plane says has room is still refused when the node's own
    cap says it's full.
  - **Transcripts in the clear**: the node always seals its transcripts (as `transcripts: {sealed: true}` does,
    whatever node.yaml says of them), so a page opens only for the reader the node seals it to, whoever the control plane
    says asked. ([Sealed transcripts](envelopes.md#sealed-transcripts))
  - **Your own instructions file** (`link/own_file_read`, the `own_instructions:` grant): never read, so it can't be
    proposed to from elsewhere.
  - **Terminals on its sessions** (`link/terminal_serve`), watching or driving: a terminal's stream isn't sealed to
    its reader, so the node can't hold it to the transcript's readers. Terminals on the machine itself work as before.
- **Where you see it:** `fleetlayer status` says when a node doesn't trust its control plane (and `--json` has
  `control.untrusted`), so you can tell which mode each machine is in. Each refusal is the caller's error, a line in the node's log and audit journal, and a problem in
  the node's health for a day (or until the node restarts), which `fleetlayer status` and the node's heartbeat show. The node reports that
  itself, so the control plane can't hide it. Nothing it refuses changes a setting of yours: bypass mode and approvals stay as
  you set them.
- **Still to come:** shared tools, commands, session starts and
  a person's words decided on the node from the signed policy and the person's signed requests. Until those land, a
  hosted control plane is trusted for them.

## How it's built

The decision engine is [Cedar](https://www.cedarpolicy.com) (Apache-2.0, from AWS, with a formally verified core):
the YAML file compiles to Cedar policies. `deny` and `only` become `forbid` policies, `allow` and the default become
`permit` policies, and Cedar's rule that a `forbid` always beats a `permit` gives principle 1. Group membership is
worked out from the patterns when a request arrives. Cedar names the policies behind each decision, which `acl
explain` shows with the YAML rule each came from.

Every refusal is published as an `access.denied` event on the `access` channel, and every decision an audit rule would
have refused as `access.audit`. A subscription an agent made that the rules no longer allow is published once as
`access.subscription_stopped` (delivered to that agent too, and shown as a refusal is), and once as
`access.subscription_resumed` when it's allowed again.

## Cases other teams will meet

- **An agent that reads untrusted input** (email, tickets, the web, public forms): put it in an untrusted group; deny
  tools and sync; mark its messages untrusted; limit its rate; give it its own Unix user and node.
- **A runner that carries out only approved actions** next to an agent that proposes them: the runner is a plugin
  (`plugin:runner@node`) and gets the reach; the agent gets little.
- **A shared, signed-in browser:** allow `use_tool` on `tool:browser@laptop` to named sessions only, never to an
  untrusted group. The machine sharing it keeps its own allow list too: both must agree.
- **An MCP server holding sign-ins for many services** (Executor, a company API gateway): front it with a node of
  its own Unix user holding the token, `check_calls: true`, deny run-code tools, `ask ... for: once` on what sends or
  deletes, and `only` rules per role ([Executor behind Fleetlayer](guides/executor.md)).
- **Secrets and skills sync:** only the hub that holds a secret may `sync` it. Nothing else may send bundles a
  machine applies, or it could overwrite them.
- **People, tenants and teams** (people signing in to services, a company and a household on one deployment, agents
  admitted to several tenants): `docs/sso.md`.
- **A team sharing one control plane:** each person's machines in a group; people message across groups, agents stay
  inside their person's group unless allowed.
- **Rolling out least privilege on a fleet that already runs:** write the rules under `audit:`, run `acl suggest`,
  watch `acl log` for a week, then promote them.
- **An agent renamed:** rules name tabs, and anyone with the node's user can rename a tab. Put rules on nodes (or
  groups of nodes) for anything that matters; tab rules are for convenience inside a trusted node.
