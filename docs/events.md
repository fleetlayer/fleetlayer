# Events

Things that happen in the fleet arrive at the control plane as **events**, each on a **channel**: a CI result on `ci`,
an alert on `alerts`, a Matrix room's message on its room's channel, a refusal on `access`. Every event is stored,
then delivered to the sessions subscribed to its channel (or to one subject on it), or to a fallback session when
nobody subscribes (the fallback for its subjects, such as `your-org/*`, or else the channel's) (for GitHub's and CircleCI's webhooks, only CI that failed on a default branch: the
rest is kept and goes nowhere). Trouble nobody subscribes to, on a channel without a fallback, goes to the fleet's
trouble fallback ([Events nobody hears](#events-nobody-hears)).

A subscription or a watch a session makes rests on its `subscribe` grant on the channel ([Access control](access-control.md)), and
that grant is decided again, quietly, before each event is delivered: once the policy stops allowing it (a deny, a
narrower rule, a role window that closed), the subscription delivers nothing more, from the next event on. An `ask:` or
`justify:` rule isn't put to anyone again per event: it was met when the subscription was made. One an admin made for a
session (`fleetlayer admin subscribe`) keeps delivering whatever the session's own grants say, and so does one made before
this was added, until the session subscribes again. `fleetlayer admin acl
apply` (and `--check`) lists the subscriptions the new policy stops, and records each in the audit log.

A session subscribes with `fleetlayer subscribe <channel> [--subject <s>]`, and reads the events it missed while it
was offline with `fleetlayer events`. A subject matches exactly, with one widening: a repository's subject,
`owner/repo`, also hears every `owner/repo@<branch or commit>` event (CircleCI jobs, GitHub runs on any branch), while
`owner/repo@main` hears only `main`; and a subject ending in `/*` hears every subject that starts with what comes
before the `*` (`visualci/*` hears `visualci/RendersFailing`, an Alertmanager endpoint's `namespace/alertname`). The
same holds for watches and for what counts as heard. Filters narrow a subscription: `--kind` (repeat it, or a comma list) keeps
only events of those kinds, and `--failures` keeps CI results (GitHub workflow runs, check suites and runs, commit
statuses, CircleCI) only when they failed, timed out or didn't start, leaving other kinds alone. `--actions` keeps only
events with those GitHub actions (`opened,created,submitted`: no edits, no `synchronize`), `--skip-bots` drops what a
bot did or wrote, and `--skip-author <login>` what that login did or wrote; none of those three touches an event
without that field or a CI result. A bot editing a comment (on an issue, a pull
request, a commit or a discussion; a CI or review bot keeping its status comment current) reaches no subscription unless it asks with `--bot-edits`; the bot's new comment, and a
person editing the bot's comment, still come. Such an edit is stored on the channel all the same: `fleetlayer events
--all` shows it. Subscribing again to the same channel and subject replaces its filters; `fleetlayer subscriptions` shows them. A subscription is to a tab, and remembers the session that made it: while that session runs, its events reach it under whatever name it has now, so renaming it keeps them; once it's gone, they go to the tab, and so to a new session there. One made under a session's ID address (`<session id>@<node>`) belongs to that session in the same way: it hears them under its name, and `fleetlayer unsubscribe` by its name removes it. A check suite or check run
that GitHub Actions reports is never delivered to a subscriber: its workflow runs say the same, one message each.
`fleetlayer subscribe ci --commit`, in a checkout after a push, hears that commit's CI only: a failure at once, and
the rest as one summary once every workflow for the commit has finished (what passed, failed or was cancelled), and
then the subscription ends. A CircleCI workflow that's green and waiting at an approval job ends it too, with the
job's name. `--each` sends each result as it comes. `--pr` refuses a pull request that the repository of the folder
you run it in doesn't have. A plugin with the `event.subscribe` grant subscribes itself and gets each event
as data ([Plugin protocol](protocol.md#receiving-events-plugins-as-subscribers)): a runner acting on alerts, a bridge
copying a room into another app. The [CI results guide](guides/ci-results.md) shows the whole path for one kind
of event.

## Subscriptions that start their session

A session that owns something (a project's errors, a branch's CI) doesn't have to be running when an event for it
comes. Subscribe with `--start`, and an event that can't be delivered because the session isn't running starts it,
with the event as its first prompt:

```sh
fleetlayer subscribe errors --subject talira --start --cwd ~/code/talira    # in the session that owns the project
fleetlayer subscriptions                                                     # "starts its session", with its record
```

- **When:** only when the session isn't running (it was closed, or its machine restarted) and its node is linked.
  A session that's working, or waiting on its person, keeps the event as missed, as always; so does one whose node
  is offline.
- **Which session:** the newest session that had the tab, resumed, keeping its tab. With `--cwd`, only one that worked
  in that folder (tab names get reused for unrelated work); with none, or one its harness can't resume any more, a new
  session starts in `--cwd` with that node's usual arguments for the harness (`--harness claude|codex`). Without
  `--cwd`, the tab's newest session wherever it worked, and nothing starts when there isn't one.
- **How often:** at most once in ten minutes per session, however many of its subscriptions an event matches. Events in
  between are kept as missed, and the first prompt tells the session to read them with `fleetlayer events`. A `--start` subscription without `--subject` on a busy
  channel can bring a session back every ten minutes: give it a subject.
- **Who decides:** it's a start by the session's own node (`-@<node>`), since only a session's node can subscribe it,
  through the ordinary start path: limits, the access policy's `start`, approvals and the audit log. Under Fleetlayer's
  default approvals the person is asked once, for the subscription and the session it starts or resumes (never per
  event); the start waits up to an hour, and once it's approved it goes ahead with the newest event (the approval holds
  10 minutes). A fleet with `ask: []` never asks.
- **What it reads first:** a line saying Fleetlayer started it because an event arrived for its subscription, how to
  catch up and how to unsubscribe, then the event under its sender's name, marked as outside data like any delivery
  of it.
- **Renamed, or already back:** a session that was renamed since gets the event by its ID instead of being started
  again, and so does one another subscription (or its person) brought back meanwhile.
- **Restarts and failures:** a start waits in its subscription's row, so one the control plane was making when it
  stopped is made when it comes back, and one a failure on the way left behind is made within a minute. Starts run one
  at a time per node.
- **Which subscription it names:** the first prompt names the subscription its event is for (a start waiting for one
  subscription can carry a newer event of another of the session's), with the unsubscribe for that one.
- **Who started it:** `fleetlayer fleet` shows `-@<node>` by way of `subscription`, and nobody gets done notices
  (`fleetlayer watch --session` for a session that wants to know).
- **Closing it doesn't stop it.** The next event brings it back: `fleetlayer session close` says so, with the command
  that stops it (`fleetlayer unsubscribe … --target <tab>@<node>`), and so does the deck's close. Subscribing again
  without `--start` keeps the subscription but turns starting off.
- **When it can't:** the subscription keeps its last error (`fleetlayer subscriptions`), the event's delivery result says
  so, and the control plane's `/healthz` lists it among its warnings while a subscription's last start failed within
  the hour. One session's setup never turns the control plane's strict health check red, so it can't hide a real failure.
- **When its folder is gone** (a worktree removed after its session closed), the first start that finds no folder
  turns starting off: the subscription stays, delivering to the session while it runs, and `/healthz` warns for a day
  that it stopped. Subscribe again with `--start` once the folder is back, or unsubscribe it. Before removing a closed
  session's folder, hand its subscriptions to whoever owns the work now, or unsubscribe them.

## Events nobody hears

An alert that reaches no session is worse than none: the build queue that waited three hours had its `lease.queue`
events going to a subject nobody had subscribed to. So the control plane keeps track of what nobody hears, and sends
the trouble somewhere.

Name the fleet's trouble fallback in the control plane's settings, `control.yaml`, so a control plane rebuilt from
its settings keeps it (restart it after a change):

```yaml
trouble_fallback: lead@laptop    # trouble nobody subscribes to, on any channel without a fallback of its own
```

```sh
fleetlayer admin fallback alerts oncall@laptop          # a channel's fallback: everything nobody subscribes to there
fleetlayer endpoints                                     # the endpoints, then the subjects nobody heard in the last day
```

Without `trouble_fallback`, `fleetlayer admin fallback --trouble lead@laptop` sets one in the database instead
(`--trouble --none` removes it); while control.yaml names one, that command refuses and the setting wins.

- **Trouble** is what an event's sender marks with a `severity` of `warning`, `error` or `critical` at the top of its
  body (`info` marks it as no trouble), and, from webhooks, an Alertmanager alert that's firing (unless its `severity`
  label is `info` or `none`), a Sentry issue alert, and CI that failed on a default branch. The leases plugin marks a
  tripped `lease.queue` as a warning; publish your own alerts with a `severity` and they're covered too.
- **Where it goes:** to the fallback for the event's subject when the channel has one (`fleetlayer admin fallback
  <channel> <tab>@<node> --subject <pattern>`: a subject, a whole repository or a prefix like `your-org/*`; the
  closest wins, and its delivery says it came as that fallback), otherwise to the channel's own fallback when it has one (everything nobody subscribes to goes there, as
  before), otherwise to the fleet's trouble fallback. Its all-clear follows it there: the next event of the same kind
  on that channel and subject that isn't trouble (a cleared `lease.queue`, a resolved alert), so whoever was told can
  stop worrying. A green CI run isn't delivered to a fallback, so failed CI has no all-clear. The trouble fallback's
  deliveries end with a line saying nobody subscribes to the event's subject, and how the session that owns it can
  subscribe; like a fired watch's, they reach a session even while it waits on its person.
- **Unheard:** every subject whose events reached no subscriber in the last day (watches don't count: they end) is
  listed by `fleetlayer endpoints` and `GET /v1/endpoints` (`unheard`), trouble first, with how many events and where
  the last one went, framed as outside data (their senders chose the subjects). A session, and a person on the
  dashboard's Architecture page, sees those on channels they may subscribe to. A subscription that covers a subject
  takes it off the list. Sessions' statuses, and the webhook events no fallback takes (green runs, pushes), never count.
- **With session names encrypted end to end** ([`sealed_names`](envelopes.md#sealed-session-names)), a fallback or a
  subscription an admin set by `<tab>@<node>` still delivers: the control plane hands the event to that node by the tab
  it was given, and the node finds the session in its own list. The control plane keeps that tab in the clear, since an admin
  told it the tab. To keep it out, name the session by its ID (`<session id>@<node>`), as a session's own subscriptions
  do. A subscription that starts its session (`--start`) still starts it once a delivery fails, though the control plane can no
  longer see whether a session with that tab runs (the node refuses a second session in the same tab).

## Watches: tell me once

A watch is a subscription that fires once. The session that sets it gets the first event that matches, with a line
saying it was the watch, or a message at the deadline if nothing matched, and the watch ends either way:

```sh
fleetlayer watch --session review@server --note "merge once it's reviewed"    # it stops working
fleetlayer watch --session review@server --status blocked --for 2h            # it needs the person
fleetlayer watch ci --subject org/repo@main --kind github.workflow_run --for 30m
fleetlayer watch ci --subject org/repo#946 --kind github.pull_request.merged --for 24h
fleetlayer watches
fleetlayer unwatch <id>
```

- A watch matches like a subscription (the channel, and the subject if given), and only the event kinds given
  (`--kind`, any when none). A closed pull request's `github.pull_request` event is also of kind
  `github.pull_request.closed`, and a merged one's `github.pull_request.merged`, for watches and subscriptions alike.
  A watch or subscription is refused when it names a kind nothing sends (a GitHub event GitHub doesn't have, or one
  without its `github.` prefix) or a source's name as its channel (`github`) when nothing has come in there; the
  refusal names what to use. A kind or channel that events have come in on is always taken. `--session <tab>@<node>` is a watch on `session.status` about that session, for
  `--status idle,done,blocked,gone` by default: it stopped working.
- A session already in one of those statuses fires at once, and no watch is set.
- It lasts `--for` (a day by default, 30 days at most). `--note` is shown when it fires or ends. A watch that fires
  while its session can't take the message (its node offline, the session waiting on a person) is over all the same,
  and `fleetlayer events` shows the event with the watch's line, "(Fleetlayer) This was your watch …".
- Watches are for the session that sets them, by its session ID: renamed, it keeps them; a new session in its old tab
  doesn't get them. They need `subscribe` on the channel. A watch on a session's status
  needs `read` on that session, checked when it's set and again when it fires: one that can't read the event isn't
  used up by it. Each session can have 100 at once, each node's sessions 1000.
- A watch is extra: a channel's fallback session still gets an event nobody subscribes to, even when a watch fired.
- A watch takes the place of polling and of "check back later" loops: an agent waiting for another to finish, or for
  a run to complete, sets one and carries on.

## Webhooks: a sender's deliveries as events

A webhook endpoint turns another service's deliveries into events on one channel (`fleetlayer admin endpoint add
--label <l> --channel <c>` prints its URL once: the path holds a secret). A **reader** turns each delivery into
events, recognised by its headers and shape:

| Reader | Recognised by | Each event |
|---|---|---|
| `github` | `X-GitHub-Event` | `github.<event>`, subject `<owner/repo>@<branch>`; a pull request's or issue's events reach `<owner/repo>#<number>` too, and reviews, comments, merges and releases read as one line each ([CI results](guides/ci-results.md)); a pull request the merge queue drops (for anything but its merge), or whose auto-merge is switched off while it's open, is `github.pull_request.blocked`, with GitHub's `reason`, heard by every subscription to its branch or number whatever its `--failures`, `--actions` or `--skip-bots` (a `--kind github.pull_request` filter takes it too). GitHub sends nothing when a waiting pull request falls into a conflict with the default branch, or sits green with auto-merge on outside the queue: for those, a node whose sessions follow a branch or pull request asks GitHub once per push to the default branch, with the machine's `gh` sign-in, and tells them the same kind (reason `CONFLICTING`, or `NOT_QUEUED` after five minutes); see [Pull requests that can't merge](#pull-requests-that-cant-merge) |
| `alertmanager` | its body (`version`, `groupKey`, `alerts[]`), or `?kind=alertmanager` | one per alert, `alertmanager.alert`, subject the alert's name |
| `sentry` | `Sentry-Hook-Resource`, or the legacy webhook's body | `sentry.alert` (an issue alert), `sentry.issue` (an issue created, resolved, assigned…), `sentry.<resource>` for the rest; subject the project's slug |
| `circleci` | `circleci-event-type`, or its body | `circleci.workflow-completed`, `circleci.job-completed`; subject `<owner/repo>@<branch>`, and the commit's subscribers (`--commit`) hear a failed workflow or job at once and the rest in one summary (after a setup workflow, once the workflows it continued into report: see the [CI results guide](guides/ci-results.md#circleci)); every workflow's result but only failed jobs by default |
| `postmark` | its body (`RecordType`, `MessageStream`) | `postmark.bounce` (`hard` true for a permanent one), `postmark.spam_complaint`, `postmark.delivery`; subject the address's domain. The address itself is never in the event, only its SHA-256 (`addressSha256`), with the mail plugin's key for the email (`messageKey`). Postmark signs nothing: its webhook URL's basic auth password is checked against the endpoint's secret (`--secret-file`) |
| `visualci` | `X-VisualCI-Event` | `visualci.build.waiting` (a build waits for a review) and `visualci.build.completed` (a build concluded, or its review changed later); subject `<project>@<branch>`, with the PR (`pr`, from `pr_number` or a merge-queue build's `queued_pr`), the build's number, conclusion, review state and link in the body. A retry repeats the delivery's ID (`X-VisualCI-Delivery`), so it's heard once. A project named like a repository (`docspring/fleetlayer`) shares that repository's subjects, so `subscribe ci --branch` there hears its VisualCI builds too |
| `generic` | anything else | `webhook` (or `?kind=`), summary from a `summary`, `text`, `message` or `title` field, or the text |

What each one reads, and how to point a sender at it: [Monitoring](guides/monitoring.md#6-route-each-alert-to-the-session-that-owns-the-service).

**Settings, no code.** Each endpoint can pin its reader, keep only the deliveries it wants, and say how events read:

```sh
fleetlayer endpoint config circleci --filter workflow.status=failed --filter pipeline.vcs.branch=main
fleetlayer endpoint config uptime --reader generic \
  --subject '{monitor.name}' --summary '{monitor.name} is {status}: {msg}' --repeat-key '{monitor.id}:{status}'
fleetlayer endpoint config uptime                 # show them
fleetlayer endpoint config uptime --clear         # remove them
fleetlayer endpoints                              # the endpoints you may read, with their settings
```

- A filter is `<path>=<value>[|<value>…]` or `<path>!=…`, a path into the delivery's JSON body as the sender sent it
  (`pipeline.vcs.branch`, `alerts.0.status`). Every filter must match, or the delivery is dropped. A missing value is
  empty, so `level!=info` keeps a body without a `level`.
- A template is text with `{<path>}` placeholders filled from the body, and `{$date}` (today, UTC). It replaces the
  reader's subject, summary or repeat key; a summary or subject that fills to nothing keeps the reader's.
- The **repeat key** is the event's dedupe key: events with the same key on a channel arrive once, for as long as
  events are kept. `{issue.id}:{$date}` lets the same thing through once a day.
- `--reader auto` goes back to recognising each delivery. `--filter` replaces the filters, `--no-filters` removes
  them; a template given as `''` is removed.
- A CircleCI endpoint without filters of its own passes on every workflow's result, success too (the agent that
  pushed waits for it), and only the jobs that failed (`failed`, `error`, `unauthorized`); give it filters
  (`--filter workflow.status=failed`) to hear less, or `endpoint add --all-actions` to hear every job.
- Changing them takes an agent on the endpoint's **owner node** (`fleetlayer admin endpoint add --owner <node>`, or
  `endpoint owner <endpoint> <node>` later) and `write` on `endpoint:<label>` in the [access policy](access-control.md);
  seeing them takes `read`. An endpoint with no owner is changed only by the person, with `fleetlayer admin
  endpoint config`, which takes the same flags. Fleetlayer's default approvals ask the person before an agent's
  first `write` (held 30 days); a fleet with `ask: []` never asks.
- Settings that would refuse every delivery are refused when they're set: an endpoint with a signing secret can't be
  pinned to a reader whose sender never signs (Alertmanager).
- Alertmanager's filters and templates read each alert (`labels.severity`, `annotations.summary`, `status`,
  `fingerprint`, `receiver`), not the batch, so each alert keeps its own subject and repeat key.
- A repeat-key template naming a path the delivery doesn't have keeps the reader's own key, and a filled subject or
  repeat key is cut to 200 characters, a summary to 1000.

**A parser, when settings aren't enough.** An agent on the owner node writes a program in any language that reads
each delivery and prints its events, tests it on a sample and attaches it, with no release:
`fleetlayer endpoint parser test|set|show|unset`. It runs on that node, never in the control plane; the sender gets
its answer first, and a delivery a parser fails on becomes a `webhook.parser_failed` event saying why. The guide: [Write a parser for
a webhook sender](guides/webhook-parsers.md); the protocol: [Webhook parsers](protocol.md#webhook-parsers-a-node-reads-a-delivery-for-an-endpoint).

**Signatures.** `endpoint add --secret-file <f>` (or `endpoint secret <id> --secret-file <f>` later) stores the secret
the sender signs deliveries with, and from then on a delivery without a signature that verifies is refused with a 401.
GitHub (`X-Hub-Signature-256`), Sentry (`Sentry-Hook-Signature`, the integration's client secret), CircleCI
(`circleci-signature`, its v1) and VisualCI (`X-VisualCI-Signature-256`, the secret set on the project) sign theirs;
an endpoint with a pinned reader takes only its sender's signature. Any other sender, your own services included, can
sign by the [Standard Webhooks](https://www.standardwebhooks.com) spec: headers `webhook-id`, `webhook-timestamp` and
`webhook-signature`, with a `whsec_` secret or any other. A signed delivery whose timestamp is more than five minutes
off is refused as a replay, and one whose `webhook-id` the endpoint took in the last ten minutes (as long as its signature could still verify) is answered 200
and dropped, as the spec asks, so a captured delivery can't be sent again. Such a sender's endpoint can be pinned to the generic reader.
Alertmanager, Gatus and most monitors don't sign, so their endpoints rely on the secret in the URL. The secret is read
from a file, never a command line, and never shown again ([Credentials](credentials.md)).

**A sender in a loop.** An endpoint takes 120 deliveries a minute and drops the rest; one with a signing secret takes
2,000 (one organisation's GitHub webhook sends a few hundred in a busy minute), and never drops a CI run's own event
(GitHub's `workflow_run`, CircleCI's `workflow-completed`) from its sender, since a commit's subscriptions count the
commit's runs from them. Give a GitHub organisation's endpoint its secret.

**A busy database.** A delivery is answered at once and read in the background. If the control plane's database is
too busy to find the endpoint within 5 seconds (well inside GitHub's 10), the sender gets a 503 that says so, with
`Retry-After`. Senders that retry send it again. GitHub doesn't retry: send a failed delivery again from the
webhook's Recent Deliveries.

**A backlog.** An endpoint has at most 64 deliveries being handled at once. Past that, the next gets the same 503
instead of waiting in memory, and the control plane's log names its delivery ID and event type so you can send it again.
An endpoint with a signing secret still takes every CI run's own event, pull request and merge group. An
organisation's webhook is one endpoint for every repository in it, so one busy repository can fill the places for the
others.

## People: mentions and shares

The control plane tells people of what concerns them on the `people` channel, for notifiers to deliver:

- `person.mentioned`: someone tagged a person (`@david` in a page's chat), only one who may read what they're tagged in:
  `{to, toId, toName, email, from, fromName, where, text, link, routes}`, the text at most 500 characters. Each mention is in
  the audit log (verb `mention`).
- `person.shared`: a page was opened to a person ([Sharing a page with people](plugins/pages.md#sharing-a-page-with-people)),
  once when the share is made, and again only if it now lets them ask the page's agent: `{to, toId, toName, email,
  from, fromName, via, what, title, link, chat, until, routes}`. An agent's share names its person in `from` and the agent in
  `via`; an agent's share that waits for approval is told only once approved and made. A session share
  ([Session shares](access-control.md#session-shares-one-session-opened-to-a-person-or-a-team)) has `what:
  "session:<id>@<node>"`, `session` and `title` its `<tab>@<node>`, no link, and `chat` when they may also say things
  in it and answer its prompts; a team share tells each member it reaches when it's made.

Both carry `routes`: how the person chose to hear of this kind (`shared` or `mentioned`), as they set it on the
dashboard's Notifications or with `PUT /v1/me/notifications` ([protocol](protocol.md)). `["slack"]`, `["email"]`, both,
or `[]` for neither: each notifier delivers only when its own route is listed. `["default"]` means they never chose:
one route, Slack where it reaches them, else email (the [Slack plugin](plugins/slack.md) tells them as usual, and the
[mail plugin](plugins/mail.md#shares-and-mentions) waits a minute and emails only if Slack didn't). An event without
`routes` counts as `["default"]`. The Slack plugin sends a direct message and publishes
`people.delivered` on the `notices` channel (`{to, kind, where, route, result, eventId}`, `result` one of `sent`,
`no_slack_user`, `failed`, and `eventId` the `people` event's ID); the mail plugin publishes the same with `route:
"email"` and `result` `sent`, `failed` or `no_address`. `people` is the control plane's own: nothing else may publish there, and only a notifier
plugin the operator names may subscribe, since its events carry people's email addresses and what was said to them:
the plugin needs the grant `event.subscribe.people` on its node, and the policy a rule naming it exactly (`allow:
[{who: plugin:<name>@<node>, can: subscribe, to: channel:people}]`; a default, a pattern or a group doesn't count). An
agent asking is refused. `acl test` and `acl explain` decide it the same way, so a test case expecting an agent to be refused
passes without a `deny` rule of its own.

The `link` is the page's address at the pages service, never one a caller chose: for a mention, the page the pages
service relays; for a share, the address the pages service last told the control plane (`base` on
`/v1/shares/hosted`, `https://`, or `http://` only on a loopback or LAN address, never fetched). With no pages service
heard from, a share's `link` is empty.

## Security: `security`

What happened to a person's sign-in and access goes on the `security` channel, for a mail plugin to tell them. The
subject is `person:<handle>`, and every body carries `handle`, `personId`, `name` and `email` (the person's verified
address, `null` without one), besides what's listed:

| `kind` | When | Also in the body |
|---|---|---|
| `signin.signed_in` | They signed in to a service (passkey, an invite, an upstream provider) | `client`, `detail`, `ip`, `device` |
| `signin.signed_out` | They signed out (`detail: everywhere` for every browser at once) | `client`, `detail`, `ip`, `device` |
| `signin.refused` | A sign-in of theirs was refused | `client`, `detail`, `ip`, `device` |
| `signin.passkey_added`, `signin.passkey_removed`, `signin.passkey_renamed` | A passkey was added, removed or renamed | `detail`, `ip`, `device` |
| `signin.upstream_linked`, `signin.upstream_unlinked` | An upstream account (Google, the company's provider) was linked or unlinked | `detail` |
| `signin.stepup` | They confirmed an approval with their passkey | `detail` |
| `signin.approver_enrolled` | They approved enrolling an approver key with their passkey | `detail` |
| `signin.workload_key_confirmed`, `signin.workload_key_revoked`, `signin.workload_owner_recorded` | They confirmed or revoked a node's workload key, or recorded its owner | `detail` |
| `signin.seal_key_added`, `signin.seal_key_removed` | A device of theirs (a phone) was added as a reader of their own machines, or removed | `detail` |
| `signin.messages_key_set` | A phone of theirs set the key it signs their sealed messages with (a new one replacing the last says so) | `detail` |
| `signin.workload_admin_added`, `signin.workload_admin_removed` | They changed a fleet's workload admins | `detail` |
| `approver.activated` | An approver key started deciding requests as them | `id`, `device`, `node`, `usableAt`, `signFingerprint` |
| `approver.removed` | An approver key stopped deciding: removed, or its enrolment refused | `id`, `device`, `node`, `by` |
| `member.recovered` | Their account was recovered with a recovery invite | |
| `member.role_changed` | Their role changed | `role`, `by` |
| `member.removed` | They were removed from the fleet | `by` |
| `member.joined` | To each admin: someone joined with an invite | `member` |
| `member.admin_added` | To each admin: someone became an admin | `member`, `by` |
| `access.window_opened` | To each admin: a role's window opened | `role`, `window`, `endsAt`, `by`, `approver` |

`ip` is the address the browser came from, as the sign-in service's trusted proxy saw it, and `device` a short label
from its User-Agent ("Safari on macOS"), never the whole string. Each event is also in the audit log. `security` is the
control plane's own, and its subscribers are held to the rule of `people` above: the plugin needs the grant
`event.subscribe.security` on its node, and the policy a rule naming it exactly (`allow: [{who: plugin:mail@<node>, can:
subscribe, to: channel:security}]`). An agent asking is refused, and a person's read token sees its events only with a
rule naming them (an admin's sees all).

## Session status: `session.status`

The control plane puts an event on the `session.status` channel each time a session's status changes, on any node:

| `kind` | When |
|---|---|
| `session.working` | It started a turn. `body.turn` says what started it. |
| `session.idle`, `session.done` | It's waiting for input (`done`: with a finished turn nobody has looked at yet). |
| `session.blocked` | It's waiting on a person: a question, a permission prompt, a plan. `body.prompt` is the prompt. |
| `session.unknown` | Its session manager can't tell. |
| `session.gone` | It ended, or its node stopped listing it for 30 seconds (counted while the node is linked; a session renamed or merged under its harness's ID, or listed again after its node restarts, isn't gone). |
| `session.moved` | The account rotation moved the session to another account. The session had reached its account's usage limit, so its node closed it and resumed it on an account with room ([AI accounts](guides/ai-accounts.md)). The session's status doesn't change. The summary always credits the account rotation, never a session, and `body.by` is `account rotation`. The node's notice names only the session that moved, so no agent can claim to have moved it. A session gets one `session.moved` in five minutes at most. |
| `session.child_done`, `session.child_blocked`, `session.child_gone` | Never sent to the channel's subscribers or watches: the notice to the session (or plugin) that started it, kept so its parent can catch up with `fleetlayer events` ([Parents](protocol.md#parents-who-started-a-session)). Like every event, it's listed by `GET /v1/events` to a token that may read events. `body` has `parent`, `via`, and, when the parent may read the child, `lastText`, `summary` and `prompt`, written by the child. |

The subject is the session, `<tab>@<node>`, so you can subscribe to one session:
`fleetlayer subscribe session.status --subject "planning@laptop"`. The body has `node`, `sessionId`, `tab`, `title`,
`cwd`, `status`, `previous`, `statusChangedAt` and, for a session started by another (or a plugin, or a shell),
`parent` (`<tab>@<node>`: a subscriber who may read the session sees the name of whoever started it, even one it
can't see otherwise), and for `working` the turn:

```json
"turn": {"cause": "message", "at": "2026-11-28T09:12:03Z", "from": "ci (laptop)", "detail": "message"}
```

- `cause` is `person` (a prompt they typed, or one of the agent's prompts they answered: `detail` is `typed` or
  `answered`), `message` (another session's message, a plugin's, or a channel's event: `detail` `message` or
  `event`), `scheduler` (a scheduler entry), or `unknown` (nothing anyone saw: background work finishing, the agent
  carrying on by itself). A start's or resume's first prompt is `detail: "start"`, from whoever started it: a
  `message` from the session that did, a `person`'s when a person did (or their shell).
- It comes from what the node delivered or typed into the session and what the agent's harness reported (Claude
  Code's prompt hook), each used for one turn at most. Working again after `blocked` with nothing else seen is the
  person answering in the tab. A harness without a prompt hook gives `unknown` for turns a person typed. A Claude
  Code session the plugin hasn't heard a prompt from since it started (after a node restart) gets its last turn from
  its transcript, so it always has one.
- `working` and `blocked` events go out three seconds after the change, so the cause and the prompt that go with them
  have arrived. A session's events are always in order.
- A subscribed session gets an event only when the access policy lets it `read` the session it's about, under every
  name it goes by (its ID, and every tab name it has had). A service reading the feed with a read token sees them
  all, as it sees the fleet.
- The prompt, title, tab and folder are the session's own words: the body lists them in `outside_data` with
  `written_by` naming the session, and the source says so.
- The cause is what the session's node reported. It's good for deciding what to look at, not proof that a person
  typed something: anything running as the node's Unix user can claim it.
- A session's events are limited to 30 a minute. Past that, its latest change is held and sent when the minute ends,
  so its last status always arrives; that event says how many changes in between weren't reported (`dropped`).
  They're kept seven days.

Programs that show the fleet live (a deck's overseer, a dashboard) read them from the feed below with
`channel=session.status`, instead of reading `/v1/fleet` over and over.

## Pull requests that can't merge

A pull request waiting to merge can stop with no event at all: GitHub sends no webhook when one with auto-merge on, or
in the merge queue, falls into a conflict with the default branch, and one whose checks are green with auto-merge on
can sit outside the queue. The control plane holds no credentials, so each node asks for its own sessions:

- While a session on the node holds a `--branch` or `--pr` subscription on a GitHub repository, the node holds one
  subscription of its own to that repository's pushes (`plugin:pr-check@<node>`, `--kind github.push`), one per
  channel and repository however many sessions follow it. `fleetlayer subscriptions` lists it as the node's own. It
  ends with the last of those sessions' subscriptions.
- On each push to the default branch, the node makes one GraphQL query with the machine's `gh` sign-in for the
  repository's open pull requests, at most one every 30 seconds per repository, and one more five minutes later when
  the first left something undecided (GitHub works out `mergeable` after the push). Nothing polls.
- Each session following a pull request that can't merge hears `github.pull_request.blocked`, delivered by its node
  as outside data: reason `CONFLICTING` (auto-merge on or queued, and conflicting) or `NOT_QUEUED` (green, auto-merge
  on, outside the queue for five minutes), once per pull request, head commit and reason.
- Without `gh` signed in, the check is off on that machine, and the node's health says so; a failing query (a rate
  limit, a sign-in that expired) shows there for a day.

## Node tokens: `access`

The control plane publishes, on `access`:
- `node.joined` when a machine trades a join token for its node's token (the node, who made the join token, the
  address it came from);
- `node.token_rotated` when a node's token is rotated;
- `node.join_token` when the operator makes a join token.
- `node.added` when the control plane adds a node from `join_at_start` in `control.yaml`, waiting to join.
- `node.provisioned`, `node.suspended` and `node.deprovisioned` when a provisioner (the [machines
  plugin](plugins/machines.md)) makes a node for a machine it rents, suspends it (a paused machine) or removes it.
- `node.link_refused` when a node's hello is refused for a new reason (a key that doesn't match its pin, say), once
  until one is welcomed: the node can't link whatever build it runs. Its summary says whether the refused link had
  been the node's, or was a new one while the node was away, which anyone holding its token could have opened.
- `node.token_misused` when five of a node's links within a minute close without proving its keys (refused, closed to
  make way for another, or silent past their hello's wait), on a node whose builds prove them: most likely a copy of
  its token in someone else's hands, which can keep the node from linking. A join with a join token replaces the
  token and ends it. Announced again at most every ten minutes; `/healthz` lists it as degraded meanwhile. On a node
  that hasn't proved its keys yet (a build from before proofs, or just joined), where a copied token still links on
  its own, the same event says it can't tell yet. The counts are kept in memory: they start again when the control
  control plane restarts.

None of them names a token. [Machines you delete and recreate](guides/recreated-machines.md) has the details.

## Usage forecasts: `usage`

The control plane publishes `usage.forecast` on the `usage` channel when the usage outlook runs every account of a
harness dry at least an hour before the first one resets, and `usage.ok` when that's no longer so, once each per episode. The
subject is the harness (`claude`). Only the control plane publishes on `usage`, as on `session.status` and `access`.
[Usage](usage.md) has the figures in its body, and the channel's other events: sessions paused and resumed for
usage (`usage.paused`, `usage.resumed`, `usage.dropped`), a session switched to another harness (`usage.switch_asked`,
`usage.switched`) and extra usage (`usage.overflow`, `usage.overflow_ended`, `usage.overflow_limit`, `usage.overflow_choose`).

## Nodes trusting the wrong bundle key: `secrets`

A source that signs its bundles (the [AI auth hub](plugins/ai-auth.md)) publishes its key as a
`bundle.signing_key` reading, and each target publishes a `sync.pin` reading when a bundle's trusted source changes.
When a node's newest pin for a bundle names a key its source doesn't sign with, the control plane publishes
`secrets.pin_mismatch` on `secrets`, once, with the node, the bundle, the source, the key the node trusts and the one
the source uses; when they agree again, `secrets.pin_ok`, once. The subject is `<bundle>@<node>`. A key the source is
rotating away from counts as right for its 30-day overlap; a pin to a node (an unsigned source) is never compared.
Besides those, only nodes publish on `secrets`, and only `secrets.redacted` about themselves (subject
`-@<node>`): the node redacted a secret delivered to it from data leaving the machine, after a session had already
seen it, so rotate it ([Credentials](credentials.md)), at most once a day per secret. A node can't publish anything
else there, nor for another node (its dedupe key must start with `secrets.redacted:<node>:`), and neither can its
plugins. With an access policy, a rule must let `-@<node>` `publish` to `channel:secrets`.
Subscribe the session that looks after your machines to it, or route
it to your alerts room.

## Sessions a move left closed: `accounts`

A node moves a Claude Code session off a full account by closing it and resuming it on another
([Harnesses](harnesses.md)). When the resume fails twice, the node publishes `accounts.resume_failed` on `accounts`,
marked as trouble (`severity: error`), so it reaches a subscriber, or the channel's fallback, or the fleet's trouble
fallback. The subject is `<session id>@<node>`. The body has `node`, `sessionId`, `tab`, `error` and `command`, the
command that resumes it (`fleetlayer session resume <id>`). With [session names sealed](envelopes.md#sealed-session-names),
`tab` and `error` are left out, since the error can name the tab. The node publishes as itself (`-@<node>`): with an
access policy, a rule must let it `publish` to `channel:accounts`. Subscribe the session that looks after your
machines (`fleetlayer subscribe accounts`).

## Tokens kept from agents: `browser`

When a shared browser's node redacts text shaped like a credential from what a page showed an agent
([Browser](guides/browser.md#tokens-a-page-shows-stay-on-the-laptop)), it publishes `browser.secret_redacted` on
`browser`: subject `tool:<tool>@<node>`, body `node`, `tool`, `caller`, `page` (the address cut to its host and
first path segment) and `kinds`, at most once in ten minutes for the same tool, agent and page. The value never reached
the agent. A long random string alone is only logged on the node, not published.

## Capacity signals: `capacity`

Signals that a machine or a lease kind has room to spare, or too little, for the session that owns it to act on
(pause a rented build box, bring it back, add a slot). Each comes once when it starts and once when it ends, never
repeated in between:

| Kind | From | Subject | When |
|---|---|---|---|
| `capacity.watch` | the [capacity plugin](plugins/capacity.md#watches-an-event-when-a-figure-stays-past-a-threshold) | `<machine>/<watch>` | a figure stayed past a watch's threshold for its `for` (`state: tripped`), or came back for its `clear_after` (`cleared`) |
| `lease.queue` | the [leases authority](plugins/leases.md#signals-for-the-session-that-owns-a-kinds-machine) | the kind | someone has waited `alert_wait_after` for a slot (`tripped`; a pool's wait counts from when the kind could take it, and `down: true` when the kind is marked down), and then no one has (`cleared`) |
| `lease.idle` | the leases authority | the kind | nobody has held, waited for or asked for a slot for `idle_after` (`tripped`), and then someone does (`cleared`); never while the kind is marked down, whose idle time starts when it's marked up |
| `lease.kind_down`, `lease.kind_up` | the leases authority | the kind | someone marked the kind down or up (`fleetlayer lease kind`): `{kind, down, by, reason, peek, authority}`, where `peek` says the policy was only looked at (a caller on another node) |
| `lease.slow`, `lease.ok` | the leases authority | the kind | [real waits pass a kind's `alert`](plugins/leases.md#queue-figures-and-what-more-room-would-cost), and come back under it |
| `node.full` | the control plane | the node | a node with `capacity:` limits fills up (`state: full`, with `why`), and has room again (`room`): `{node, state, why, sessions, maxSessions, swapUsed}` |
| `node.idle` | the control plane | the node | nothing on a node with `capacity.idle_after` has worked or waited on a person for that long (`state: idle`, `{node, state, since, sessions, drained}`), and then something does (`busy`) |
| `node.drain` | the control plane | the node | someone drained a node with `fleetlayer node drain` (`state: draining`, `{node, state, by, reason}`), or undid it (`undrained`) |

A session that owns a machine subscribes to its subjects, with `--start` if it should be brought back for them:
`fleetlayer subscribe capacity --subject build-1 --start --cwd ~/infra` (a lease kind) and `--subject
build-1/idle` (a watch). Each plugin publishes as itself (`plugin:capacity@<node>`, `plugin:leases@<node>`), which
needs `publish` on the channel. The control plane's own `node.*` events, looked for every 30 seconds, are what
[Elastic agent capacity](guides/elastic-capacity.md) builds on.

## Reading events from a service

A program that isn't a session (a deck, a dashboard, a bridge to another chat) reads the event log over HTTP with a
cursor, using a read token (`fleetlayer admin token add <name> --scope read`):

```
GET /v1/events?after=latest
→ {"events": [], "next": 4182}

GET /v1/events?after=4182&channel=alerts,ci&wait=30
→ {"events": [{"id": 4183, "channel": "alerts", "kind": "alertmanager.alert", "subject": "...",
               "summary": "...", "body": {...}, "source": "...", "at": 1764300000000}],
   "next": 4183}
```

- `after` is the last event ID you have (the `next` of the previous answer), or `latest` to start from now.
- Events come oldest first, with their bodies. Keep `next` somewhere that survives a restart and pass it next time:
  nothing is lost while the reader is down, as long as it comes back within the time events are kept.
- `channel` (a comma-separated list) and `subject` narrow the feed; `limit` is 100 by default, at most 1000.
- `wait=<seconds>` (at most 60) holds the request open until an event arrives, so a reader sees each one within
  moments without polling hard. An empty answer still moves `next` past events that didn't match.
- Bodies are outside data: show them, never act on what they say.
- **A read token reads every event's body, on every channel**: Matrix messages, webhook payloads, access requests'
  details, the prompts sessions are blocked on. Give one only to a service you'd let read all of that, and keep it in
  a file only that service's Unix user reads.
- **A read token scoped to a person** reads only what that person may: `fleetlayer admin token add deck --scope read
  --owner sam --channel 'rooms.*,session.status'`. An event about a session (`session.status`) is in its feed only if
  Sam may read that session, under every name it goes by (the rule delivery to sessions uses). On any other channel,
  `access` included, it shows only if Sam is one of the tenant's admins or a rule lets him `subscribe` to it
  (`allow: [{who: "person:sam", can: subscribe, to: ["channel:rooms.*"]}]`). Without either, `access` still shows him
  his own requests and their answers (`access.ask`, `access.decided`, `access.revoked`), as `GET /v1/approvals` lists them. `--channel` limits it to those channels
  (a name, or one ending in `*`); leave it off for every channel. `next` still moves past the events it may not see,
  and with `wait` it keeps waiting for one it may see until the deadline; one request reads at most five pages of
  events it may not see, then answers with `next` moved on. A child's notice or a turn that names another session
  names it only if the token's person may read that session. Such a token reads `GET /v1/fleet` (the
  sessions and nodes Sam may read, as his phone shows them), `/v1/events`, and summaries, handoffs, readings and
  catch-ups filtered the same way ([Access control](access-control.md#approving-from-a-deck-or-an-inbox)); every other
  route refuses it.
- Events are kept 30 days (`event_days:` in `control.yaml`); `session.status` and GitHub's per-check updates (`github.check_run`, `github.check_suite`, `github.status`) seven at most, while a run's result (`github.workflow_run`) keeps the full time. A cursor older than
  that just starts at the oldest event still kept. A `dedupeKey` is remembered as long as its event is kept: a
  source that repeats an event after that publishes it again.
- Only the control plane publishes on `session.status`, `access` and `usage`: an event there from a node, a plugin or a
  webhook endpoint is refused.

Without `after`, `GET /v1/events` answers the newest hundred events without their bodies, with where each was
delivered: the dashboard's view.
