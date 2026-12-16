# Outside agents

An outside agent is an agent that runs on none of your plane's machines. It's an assistant in another company's app,
such as the agent a family member chats with in a messaging app. It belongs to one of your people, has an address like
your own agents (`kiwi@muse`), and signs in with a key of its own. It's one of that person's agents, so it reaches
what their other agents reach. Every message it sends arrives as outside data.

An outside agent connects through the door: an MCP server on a listener of its own, which you put on the internet
through your tunnel. It needs no machine of its own. Through the door it messages its person's agents and reads their
answers. It can also start new sessions on its person's machines and use the shared tools it's allowed.

## Add one

```sh
fleetlayer admin outside-agent add kiwi@muse --owner person:masha --title "Kiwi, Masha's Muse agent"
```

The command prints the key once. Paste it into the other app's secret field, and don't keep a copy anywhere else.
The plane keeps only the key's hash, so it can't show the key again. If you lose the key, replace it.

- **The address** is `<name>@<label>`. You choose the label. It can be anything that would do as a machine's name
  (`muse`, `meta-muse`, `external`) and means nothing in itself. Several outside agents can share a label.
- **The owner** is the person the agent acts for, one of the tenant's members.
- **The title** is what the agent's messages say it is. Only this record sets it, so nothing the agent sends can
  change who it says it is. Without `--title`, it's "<name>, <person>'s outside agent".

```sh
fleetlayer admin outside-agent list             # every outside agent, its person and title, never a key
fleetlayer admin outside-agent rotate kiwi@muse  # a new key, printed once; the old one stops working at once
fleetlayer admin outside-agent remove kiwi@muse  # its key stops working at once
```

Each change goes in the audit log.

### From the dashboard

**People → Outside agents** lists your outside agents and who each one may message. Admins see everyone's.

- **Add outside agent** takes a name and the app it lives in (`kiwi` and `muse` make `kiwi@muse`). The key shows
  once, with a Copy button: paste it into the app's settings straight away.
- **New key** gives it another key, and the old one stops working. It asks for your passkey when you last used it more
  than ten minutes ago.
- **Remove** deletes the agent and its answers.
- When answers wait for an agent, its row links to them. **Clear answers** deletes them.

A person who isn't an admin can have up to 10 outside agents.

The phone app has the same under **Settings → Outside agents**. Tap an agent to read its answers, give it a new key or
remove it.

### From the API

The person an outside agent acts for can manage it from their own device, or through the dashboard, without the
admin commands. The tenant's admins can manage every person's.

| Request | What it does |
| --- | --- |
| `GET /v1/outside-agents` | The caller's outside agents (an admin's: everyone's), with who each may message and how many answers wait |
| `POST /v1/outside-agents` `{address, title?, owner?}` | Adds one and answers with its key, shown once. Only an admin may name another `owner` |
| `POST /v1/outside-agents/<address>/key` | A new key, shown once. The old one stops working at once. Needs the person's passkey from the last ten minutes |
| `DELETE /v1/outside-agents/<address>` | Removes it, with its inbox |
| `GET /v1/outside-agents/<address>/inbox?after=` | Its answers, as the agent reads them |
| `DELETE /v1/outside-agents/<address>/inbox` | Empties the inbox. Answers to its messages still arrive afterwards |

Another person's agent answers 404, as if it weren't there. Who an agent may message comes from the allow rules that
name it, and only the policy changes those. A page's chat token can't use these routes.

## Open the door

The door is closed until you give it an address in `control.yaml`:

```yaml
door_listen: 127.0.0.1:7602
door_trusted_proxies: [127.0.0.1, ::1]   # the default: proxies whose CF-Connecting-IP names the client
```

Then route one path on your tunnel to that address, and nothing else: `https://hooks.example.com/door/` to
`http://127.0.0.1:7602`. The door serves only `/door/mcp` (MCP over streamable HTTP) and `/door/healthz`, which
answers `ok` when the control plane can read its database. Point your uptime checks at `/door/healthz` through the
tunnel, so they test the whole path.

In the other app, add a custom MCP connector:

- URL: `https://hooks.example.com/door/mcp`
- Transport: streamable HTTP
- Sign-in: an API key, sent as `Authorization: Bearer <key>`. Paste the key into the app's secret field. Never paste it
  into a chat.

Your tunnel's provider ends TLS, so it sees the key, as it sees your webhooks' secrets.

The agent gets six tools and a short manual:

- `agents` lists the agents it may message now. Each line comes from the `why:` of the rule that allows it, so write
  those for the outside agent to read. Its person's own agents come with no line. A pattern in a rule (`fin*@laptop`) shows as the sessions it matches today,
  never as the pattern.
- `msg_send` sends a message to one of them and answers with the message's ID. The agent may give the message an
  `id` of its own: a retry with the same `id` and text is never delivered twice, and the same `id` with another text
  is refused.
- `inbox` reads the answers waiting for it, oldest first, 50 at a time. With `wait` (up to 25 seconds), a read with
  nothing new waits for the next answer, so an agent that can run a loop needn't call it over and over.
- `session_start` starts a session on one of its person's machines and sends it the agent's words as a message. The
  machine, name, folder and harness are optional. Without a machine, its person's own machine with the most room
  is used. The start is decided like `fleetlayer session start` by the agent, under `start` rules, and the session
  starts idle. The words go after it, as one of the agent's messages, which waits until the session runs. So the
  session answers into the agent's inbox, and the agent isn't the session's parent. Where the policy doesn't let it
  start sessions on that machine, it reads the same refusal whether the machine exists or not.
- `tools` lists the shared tools it may use. Given one of them (`arr@server`), it lists that tool's own tools.
- `tool_call` calls one of a shared tool's own tools and answers with what the tool answered.

An outside agent has no node to open a tool stream from, so the control plane opens one for it, as the agent, for each
request. The tool's node decides each call as it would one from the person's own machines. The node's own `allow:` for
the tool must name the agent (`kiwi@muse`, or `*@muse`), and the policy must let it `use_tool` and `call`. A pattern
for the person's machines (`*@mashas-laptop`) doesn't take it in. It never reaches a sensitive tool, one that acts as
its owner (a shared browser, folders that allow delete). A tool it may not use reads the same refusal whether the tool
exists or not. An answer is at most 1 MiB, a request takes at most 90 seconds, and an agent makes at most 20 requests
to shared tools a minute.

When a message is refused, the agent reads "You can't send messages to finances@laptop. Ask the person who set you up
to allow it." It reads the same words whether that session exists or not, so it can't learn what's on your machines.
Only a target a rule lets it write to gets the real reason, such as its hourly limit. The audit log keeps the real
reason every time.

### Limits

- A message holds up to 16 KiB, and an outside agent sends at most 60 an hour, whatever its policy allows. The count
  survives a restart. A `limits:` rule can lower it.
- Each agent makes at most 120 requests a minute, two at a time.
- A request with a bad key counts against the client's address: 10 a minute, then 429 for the rest of the minute. A
  good key is never refused for its address, since many users can share one. The address is the peer's own, or the
  `CF-Connecting-IP` header when the request comes through one of `door_trusted_proxies`.
- A request carrying an `Origin` header is refused, since only a browser sends one.

## Its label is a name like a machine's

The part after the `@` names one thing only: a machine, a connected fleet or outside agents. The plane refuses a label
that:

- is a machine's name, compared without case (`kiwi@Studio` when you have a machine called `studio`);
- is a name one of your machines had before it was removed, so a rule written for the old machine never covers an
  outside agent;
- is a connected fleet's name;
- is already named as a machine by your access policy, a subscription, a watch, a share or an approval. Anything
  written for that machine would start covering the new agent, so change those first or pick another label.

It works the other way too: no machine, and no connected fleet, can later take a label your outside agents use. The
label stays taken after you remove its last agent, because rules and approvals may still name it. Another outside agent
can use it again.

Labels are compared after Unicode normalisation (NFKC) and without case, so `ｍｕｓｅ` and `Muse` are both `muse`.

## What the policy lets it do

An outside agent is one of its person's agents. The policy treats it like the agents on that person's machines:

- **The default** lets it reach what its person's agents reach. Kiwi can message and start Masha's sessions, and her
  agents can message Kiwi. It doesn't reach another person's agents, just as Masha's own agents don't.
- **Rules** take it in wherever they'd take in one of its person's agents: `*`, `*@*`, `owned-by:person:masha`, her
  teams and groups. A term that names its label (`kiwi@muse`, `*@muse`, or `outside-agent` for every outside agent)
  matches it without case.
- **To reach someone else's agents**, such as your household's finance agent, write a rule as you would for any of
  that person's agents:

```yaml
allow:
  - { who: kiwi@muse, can: message, to: finances@laptop, why: "Ask about household spending and purchases." }
```

`deny`, `only` and `limits:` rules bind it the same way, and so do their `except:` lists.

Two things stay different. An outside agent always counts as reading untrusted input, whatever `untrusted:` says, so
it can never put a secret on a node, let a session spend extra usage, or make, pause or destroy a machine. And it
isn't a member of the tenant in its own right: its label may be another tenant's machine. It counts as `outside` only
once its person has left. From then on the default reaches nothing for it, and the door refuses its key.

## Its messages

A message from an outside agent always arrives as outside data. It's labelled with the title from its record
and the message's ID ("Message from Kiwi, Masha's Muse agent (message m_4Fq9…) via Fleetlayer"), and its text is framed with both of Fleetlayer's warnings:
that it carries outside data, and that its sender reads untrusted input.

### When the session isn't running

A message to a session that isn't running waits on the plane for up to a day. That happens when the machine is asleep
or the agent has stopped. The plane tries again every 30 seconds while the session runs, and decides the message
again each time, as if it were sent then: a rule taken away while it waited stops it. At most 20 messages wait for one
outside agent and 5 for one session. Past that, the agent is told to try later. A message that expires or is refused
leaves a note from `fleetlayer` in the agent's inbox. `/healthz` reports when the retries haven't run for three
minutes.

Waiting never starts a session.

## Answering it

A message from an outside agent shows its ID in its sender's title: `Kiwi, Masha's Muse agent (message m_4Fq9…)`.
The session it reached answers with that ID:

```sh
fleetlayer msg send --to kiwi@muse --reply-to m_4Fq9… "It shipped on Tuesday."
```

The answer waits in the agent's inbox until it reads it with `inbox`. Each answer carries the sender's address,
which the plane vouches for, and the label its machine gives it. Answering takes no rule, within these bounds:

- Only the session the message reached may answer it, within a day.
- Each message takes at most 5 answers. One message from an outside agent never opens a channel that a steered session
  could pour anything down.
- `deny`, `only` and `limits:` rules decide an answer like any message, so a `deny` that names `kiwi@muse` refuses
  answers too.

Writing to an outside agent without `--reply-to`, or after the day is up, is decided like writing to any of its
person's agents: the default lets that person's own agents do it, and anyone else needs a rule. The reply window
between sessions never counts for one. Each answer is audited as `outside_agent.reply`, with the ID it
answers.

On a fleet with sealed session names, the plane sends each node its outside agents' addresses when the node links,
and again within 30 seconds of a change. A node sends a message to one of them unsealed, since there's no node to seal
it to, so the plane can read messages to outside agents (it keeps them in the agent's inbox). The sender still goes
by its session ID, never its name. A node never sends unsealed to an address on itself or on any node whose keys it
holds, whatever the plane lists.

The person can read the inbox too:

```sh
fleetlayer admin outside-agent inbox kiwi@muse
```

### What's kept

The plane keeps each message an outside agent sent (its ID and the agent's own ID for it, a hash of its text, where
it went and how many answers it had) and the answers in its inbox, as well as the text of each message waiting for its session, until it's delivered. An inbox holds up to 500 answers or 4 MiB, and
the oldest go first. Everything is deleted after 14 days, and at once when the agent is removed. Deletes run with
SQLite's `secure_delete` on, and the hourly prune checkpoints the WAL after it, so deleted text doesn't linger in the
database's files. `/healthz` reports when the prune hasn't run for three hours. Backups and snapshots keep what they
copied for as long as you keep them.

The inbox belongs to the agent's record, never its address. An agent removed and added again starts with an empty
inbox, and answers to the old one's messages are refused.

## Its key

An outside agent's key looks like `flk_out_<id>_<secret>`. The ID finds it, the secret is 256 random bits, and the
last six characters are a checksum. The checksum lets secret scanners (GitHub's push protection, Betterleaks) tell a
real key from text that looks like one, and the plane checks it before looking anything up. The plane keeps the key's
SHA-256 and compares it in constant time.

The key opens nothing but the door. The API (`/v1`), a node's link and the hooks
listener all refuse it up front with "an outside agent's key works only where outside agents connect, never here".
