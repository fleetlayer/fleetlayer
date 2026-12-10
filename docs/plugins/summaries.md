# fleetlayer-summaries

Summaries of every agent session on a machine: a one-liner, a paragraph and a page per hour of activity. Fleetlayer is
about seeing and steering what your agents do, and this is how you see it without reading transcripts.

It's a **node plugin**, never part of the control plane: it reads transcripts on the machine where they are. Each
summary goes to two places:

- **A Markdown file on the node**, your own copy: `<dir>/<session id>/<YYYY-MM-DDTHH>.md` for an hour (default
  `dir`: `~/.local/share/fleetlayer/summaries`), `day-<YYYY-MM-DD>.md` and `week-<YYYY-Www>.md` for the day and week
  chunks of old history. Characters other than letters, digits, `-`, `_` and `.` in a session ID become `_`. Each file
  has front matter (session, node, agent, tab, dir, period, activity times, `written_at`) and `## Sentence`,
  `## Paragraph`, `## Page` sections (claude-summarizer's layout). Sync and back it up however you like, point it into
  a notes vault, or feed it to your own search index. Fleetlayer doesn't sync it for you: the
  [sync guide](../guides/sync.md) covers the choices.
- **The control plane**, for search and the web UI: the node publishes each summary over its link (held in order
  while the link is down), and the control plane stores it with full-text search. `fleetlayer summaries <words>`
  searches the fleet, `fleetlayer summaries --session <id>` shows a timeline, and `fleetlayer fleet` shows each
  session's latest one-liner. `publish: sentence` sends only the one-liner, `publish: none` nothing.

## Sealed summaries

With `sealed_summaries: true` in the control plane's control.yaml, summaries reach the control plane only encrypted end
to end, as [sealed envelopes](../envelopes.md). Each node encrypts what it publishes, signed with its own key, and the
control plane keeps the envelope with `sentence: "Sealed"` and the rest empty, dropping any summary that arrives
readable. A node opens them again when it reads them, so `fleetlayer summaries --session`, `fleetlayer fleet` and the
`fleet` tool show the text as before.

**Who can read them.** The node that wrote a summary, and the nodes whose keys it has anchored at the
[sign-in service](signin.md): the nodes whose keys a person confirmed there, which a node checks for every node the
fleet lists, every ten minutes. A node the control plane merely lists is never a reader. A node believes a summary only when it's
signed by the node it names, with the key that node's anchor names, and only for the place it was sealed for (that
node, session and hour), so the control plane can't move it. On a fleet without a sign-in service, each node
reads only its own sealed summaries.

**Only the same owner's machines,** once there are several. A node seals its summaries and session names only to the
anchored nodes with its own owner (the same person, the same team, the whole organisation, or nobody: the admins'), and
believes them only from those, so a member's summaries never reach another member's machine or the admins' machines (the
admins' devices still follow the control plane's `adminDevices`, below). It takes each owner only from the sign-in service, as
an admin confirmed it there with their passkey, never from the control plane. Each owner counts only for the key the
node anchored that machine's keys to, so a name reused for a new machine never passes the new machine's owner off onto
the old keys: until the name is anchored afresh, that machine is left out. It asks again every 15 minutes, so a
machine handed to someone else stops reading within 15 minutes (within the hour while the sign-in service can't be
reached). A node whose owner isn't confirmed, or can't be checked for over an hour, is left out (and the node logs
which, and why, asking again a minute later); while its own owner isn't known, a node seals only to itself.

It starts by itself, the first time the owners the sign-in service shows, this node's and those of the nodes it
anchored, include two different people or teams (machines nobody or the whole organisation owns don't count, so a server
nobody owns starts too once it sees two people's machines), and stays on from then (`same-owner` in its state folder
records when): a control plane with one person, or whose owners aren't recorded, changes nothing, and the control plane can't
turn it off by saying anything. node.yaml can decide instead:

```yaml
summaries:
  same_owner: true   # always, from the start
  # same_owner: false  # never: every anchored node reads, whoever owns it (the node warns at start if it had started)
```

Owners are recorded when an admin confirms a node's key, so nodes confirmed before that have none: record theirs in one go on the
sign-in service's `/workload/owners` (an admin's passkey, one button), or confirm each again (`fleetlayer identity
enrol` on it, then `/workload/confirm`), or it's left out once its neighbours start. `fleetlayer identity status` on a
node shows its `owner`, or `ownerError`. A machine whose owner
isn't confirmed neither starts it nor is left out while it's off, so on a shared control plane confirm every machine's owner
before the second person's machines join. Once it's on, nobody's machines (the admins') count as another owner than a
person's: give your own machines to you. The `same-owner` file belongs to the node's own Unix user, so deleting it turns
it off again, as `same_owner: false` does.

**The control plane's admin devices** are readers too, on the admins' machines only: every machine while one person signs
in, then a machine an admin, the tenant or nobody owns. A member's machine and a team's never seal to the admins'
devices, so a member's sessions stay hers (the control plane says which in its fleet answer, `adminDevices`; one that
doesn't say gets no devices). On those machines, once the node knows which fleet key to trust: pin it as the node's
Unix user with `fleetlayer plane root show --url <control plane> --root fr_…` ([fleet key](../plane-root.md)). The
node then checks the fleet key's chain against that pin and against how far it has checked the chain itself
(`plane-root-seen.json` in its state folder, so a control plane can't hide an admin's removal by serving an older chain),
takes the sealing keys the control plane serves (`GET /v1/seal-keys`) only when one of the fleet key's admins signed them,
one per admin and never older than one it has already seen from that admin, and seals to them as well. It asks again
every five minutes; when the control plane can't be asked it keeps what it learnt for 15 minutes, then seals to nodes only.
With no pin it seals to nodes only, and says once in its log where it looked: the pin is read from
`$XDG_CONFIG_HOME/fleetlayer/plane-roots.json` or `~/.config/fleetlayer/plane-roots.json` as the node's service sees
them, so pin as the node's Unix user. Once it has used a fleet key, the node finds its pin by that fleet key, never by an
address the control plane moves it to. When the control plane is replaced (a new fleet key), re-pin node.yaml's address to the new
root (`--repin`): the node follows that re-pin and starts its record (`plane-root-seen.json`) again. A chain that
fails its checks (a rolled-back or forked chain, another fleet key) is a warning in the node's log. A node with a fresh state folder
trusts the chain the control plane serves from the pin onwards, so keep the pin current (`plane root show` again after an
admin is removed).

**Reading them on a phone.** On a phone that holds one of the fleet key's admin keys, the fleet key settings have
**Read sealed summaries here**: it makes the phone's own sealing key (kept on the phone, never synced), signs its
binding with the admin key (asking for your face or fingerprint) and sends it to the control plane. From then on the nodes on
the admins' machines seal each new summary to the phone too, and the phone shows its sentence. The phone believes a
summary only when it's sealed to it, it's for the node and session it's shown under, and that node's signing key
signed it, the key the fleet lists for the node and that the phone pinned the first time it opened one from it (a
changed key isn't believed). Summaries it can't open show no line. The iPhone app has it from iOS 26 (its key in the
phone's own Keychain, never synced), and so does the Android app (built, not yet on Google Play); the Mac app comes
later.

**A person's own devices.** A machine a person owns (as an admin confirmed it at the sign-in service) also seals each
summary to the devices that person recorded at the sign-in service herself: each device's key signed by its approver
key, which the sign-in service pinned to her, and confirmed with her passkey (the sign-in service checks both, and the
node takes its word, as for owners). Admins can remove a device (a lost phone), never add one. The node asks the sign-in
service for its owner's devices with a signed request, which it answers only to that person's own machines, and checks
that the answer is for her. Each answer carries her set's version, kept on disk, so an older set (one that still lists a
removed phone) is never taken again. A removed device stops getting new summaries within 15 minutes, or within an hour
while the sign-in service can't be reached (the last answer serves that long); a refusal from it means no devices at
once. A sign-in service restored from a backup with an older version is refused until `person-devices-seen.json` in the
node's state folder is deleted. A machine owned by a team, the organisation or nobody seals to no one's own devices (the
admins' devices follow `adminDevices`, above), and neither does one whose owner isn't confirmed. Session names follow
the same readers ([sealed session names](../envelopes.md#sealed-session-names)), so her phone shows her own sessions'
names too. She records a device on the sign-in
service's `/account/devices/add`, which the phone app opens by itself once its approver key counts (and from Settings,
Approve from this phone, later), and lists or removes them on `/account/devices`.


**Once on, it stays on.** The first time a node hears that summaries are sealed, it records when
(`~/.local/state/fleetlayer/sealed-summaries`) and seals from then on, whatever the control plane says later. While
it does, a summary that isn't sealed and was written after that moment is shown as "Sealed" with a `sealedProblem`,
since the control plane could have written it: that's every summary not sealed, older ones too, because the date on
it is the control plane's word. To turn sealing off, turn the setting off and delete that file on each node (and the node.yaml setting below, where it's set). A node
that has never heard from the control plane waits up to five minutes for it before each summary, then drops that
summary. While the setting has never been on, summaries go to the control plane readable as before.

**A node can turn it on itself.** On a control plane someone else runs, whose operator could leave
`sealed_summaries` off, put this in the node's node.yaml:

```yaml
summaries:
  sealed: true
```

The node then seals every summary it publishes from its start on, whatever the control plane says, records it in the
same file, and treats unsealed summaries as above. The control plane keeps the sealed envelope it gets either way, so
only a control plane with `sealed_summaries` on also drops what other nodes send readable. Set it on every node of the fleet
to keep all summaries sealed.

**What it protects, and what it doesn't:**

- The control plane, its database and its backups never hold a sealed summary's text. Once a node seals, the control
  control plane can't show it a summary of its own making, move one to another node, session or hour, or show an older one in
  place of one the node has already read (the node remembers what it read until it restarts).
- It can still drop summaries, hold them back, or show a session's older summary to a node that hasn't read the newer
  one. A node trusted for its own sessions could sign summaries under another node's session IDs as its own. The
  control plane sees which sessions exist, when they were active, and how much they wrote.
- A control plane that turns the setting on, even once, makes every node seal and hide unsealed summaries from then on,
  until a person deletes the file on each node. A node's own `summaries: {sealed: true}` turns it on before
  the control plane ever does, and keeps it on even where that file can't be written.
- A node that seals refuses catch-ups ("since your last message"): only the control plane would read their text.
- A node whose control plane it doesn't trust (`control.untrusted`) writes at most `summaries: {catchups_per_hour: …}`
  catch-ups an hour for it (6 unless set, 0 for none), since each one spends your AI usage.
- Search and mentions (`fleetlayer summaries <words>`, `--mentions`, `fleetlayer find`) find nothing in sealed
  summaries. Searching on the reader's side comes later.
- The dashboard opens them through its own node where that node is one of their readers ([reading sealed
  summaries](../dashboard.md#reading-sealed-summaries)), and shows "Sealed" elsewhere, as does a phone that hasn't
  been made a reader (above).
- Summaries written before it was turned on stay as they were.

## Reading them

- `GET /v1/fleet`: each session carries `summary: {sentence, paragraph, page, lastActivity}` from its newest record.
- `GET /v1/summaries?session=<id>`: the session's whole timeline, oldest first, every record with its period,
  activity times, `writtenAt`, tab, dir and `origin` (`node`, or `claude_summarizer` for imported history).
- `GET /v1/summaries?q=<words>`: full-text search, best match first.
- `GET /v1/summaries?mentions=<text>`: the sessions whose summaries mention that exact text (an ID such as `sc-1234`,
  a PR number, a Sentry short ID), with the newest mentioning record of each. `fleetlayer summaries --mentions`.
- `GET /v1/summaries?since=<cursor>&limit=<n>`: the feed, for a program that keeps its own copy: every record
  written after the cursor, oldest first, with `nextCursor`. A cursor is `<writtenAt ms>:<rowid>` (each record carries
  its own `cursor`) and pages exactly; a bare `<writtenAt ms>` is inclusive, so records sharing that moment come again
  and an upsert by (node, session, period) absorbs them. A replaced record gets a new `writtenAt` and comes round
  again. Deletions come through the feed too, in order: `{deleted: true, node, sessionId, period: {kind, key} | null,
  cursor}`, where a null period means every record of that session from that node (`fleetlayer-control
  summaries-delete`). A tombstone's cursor is `<writtenAt>:t<id>`.
- `POST /v1/sessions/<id>/catchup`: "since your last message", from the session's node. Answers at once from the
  node's cache (with `stale: true` and a new one started when the transcript has grown), else waits while it's
  written. A node that seals summaries refuses it: the control plane would read the text.
- These take a bearer token: `fleetlayer admin token add <name> --scope read`.

## Importing claude-summarizer's history

Once per machine: `fleetlayer summaries --import <claude-summarizer output dir>`. Every Markdown update becomes a
record (`origin: claude_summarizer`), written as a file and published, and claude-summarizer's byte offsets are
adopted so nothing it summarised is summarised again.

## Setup

```yaml
plugins:
  - name: summaries
    command: fleetlayer-summaries
    grants: [sessions.watch, summary.publish, message.send]
    config:
      dir: ~/notes/summaries            # optional
      publish: full                      # full | sentence | none
      model: sonnet
      user_name: Sam                     # "since Sam's last message"
```

It runs headless Claude Code (`claude -p`) for each summary, so it spends tokens: by default at most one summary per
session per 30 minutes, only after a session has been idle for a minute, and only when there's enough new activity to
be worth a call. With the account rotator installed (it moves Claude Code sessions between your accounts, see the
[AI accounts guide](../guides/ai-accounts.md)) it uses the account with the soonest weekly reset, and skips
accounts that are 98% through their week or have a full 5-hour window. An account that answers with a usage limit is
left alone until its 5-hour window resets (an hour when the reading doesn't say). A summary that stops for want of an
account waits and is tried again by itself: a minute after a usage limit (on another account), or when the soonest
limited account has room again (every 15 minutes when nothing says when).

**Watching it.** The plugin reports to its node with `_fleetlayer.dev/plugin/status` (the protocol's section 10),
published as the reading `plugin.status`, key `summaries`:

```json
{"plugin":"summaries","problem":null,"detail":{"lastSummaryAt":"2026-11-27T08:12:40Z","waiting":1,
  "oldestWaiting":{"session":"45be65c7-…","tab":"billing tests","since":"2026-11-27T09:30:02Z",
  "why":"You've hit your 5-hour limit · resets 10:30pm","nextTryAt":"2026-11-27T09:31:02Z"}}}
```

`problem` is set once a summary has waited more than an hour past the soonest reset it waits for (an hour after it
began, when no account says when it frees up), and the node's health and heartbeat turn red with it.

## Sessions waiting on you without asking

A session that ends its turn with a question, a draft for your yes or a PR to approve, but doesn't ask with
`fleetlayer ask`, waits where you won't see it: you read Needs you, not every session's replies. When the summary
model reads such a turn (the newest one, from the last few hours), the plugin waits `nudge_after_seconds` (120) and,
if the session is still idle with no question open and no prompt showing, sends it one message: "You seem to be
waiting on Sam, but haven't asked them …", so it asks properly or carries on. The message is a fixed sentence with
only `user_name` in it: nothing the model wrote or a session read goes into it, and it goes only to that session. Once per idle
stretch; never to a session that asked. It needs the `message.send` grant (above); without it, the node refuses the
message and the plugin says so once in its log. Turn it off with `nudge_unasked: false`.

## How it decides (the engine)

A port of claude-summarizer (MIT). The plugin follows the node's sessions (`_fleetlayer.dev/sessions/subscribe`) and
turns their status changes into the engine's signals. The engine owns: transcript discovery (`~/.claude/projects`,
`~/.codex/sessions`) and byte offsets, the noise filter (wake-ups, tool output, compactions, slash commands, the
session manager's own auto-continue messages), the "worth a call" threshold, `no_change` answers, the idle timer and
its cancellation, the gap (an idle inside it is scheduled for when it ends, never dropped), one pending summary per
session, at most `max_concurrent` calls, the start-up and daily sweeps, day and week chunks for old history, the
48,000-character input cap and its trimming order, the skips (subagents, `codex exec` reviews, headless runs), giving
up on a chunk after three failures, and its own state under `~/.local/state/fleetlayer/summaries`. Offsets move only
after a successful call. A blocked session (waiting on a person) is never summarised; `done` counts as idle.

Settings and defaults: `idle_seconds` 60, `min_gap_seconds` 1800, `max_concurrent` 2, `input_cap_chars` 48000,
`daily_chunk_days` 30, `sweep` true, `model` sonnet, `enabled` true, `nudge_unasked` true, `nudge_after_seconds` 120.

The plugin hands the node a `fleetlayer_protocol::summary::SummaryEvent`: `Summary(SummaryRecord)` (key: session ID
and period; a later record for the same period replaces it), `Activity` (the last real activity, after every
successful call), `Catchup` (not published yet) or `Waiting` (a turn waiting on the person, for the nudge above; never
published).
