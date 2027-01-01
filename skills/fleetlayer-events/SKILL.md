---
name: fleetlayer-events
description: Hear events on a Fleetlayer fleet and wait without polling. Use after every push (`fleetlayer subscribe ci --commit`), when you'd otherwise poll CI, a pull request, a review or another session (`fleetlayer watch`), when you become a project's coordinator and must subscribe to its repositories, error tracker and alerts, when an event arrives from a channel (alerts, CI, a Matrix or Slack room, another session's status, usage or capacity), to catch up on events you missed (`fleetlayer events`), or to shape a webhook endpoint your node owns (filters, subjects, a parser).
---

# Events, subscriptions and watches

Everything a session waits on (CI, reviews, alerts, another session finishing) comes to it as a message: subscribe
or set a watch, then get on with something else. The `fleetlayer` skill covers messages and sessions.

## Channels: alerts, CI results and chat rooms

Events (a CI result, a monitor's alert, a message in a Matrix room) arrive on named channels, and reach the sessions
subscribed to them, as outside data:

```sh
fleetlayer subscribe infrastructure-alerts                  # every event on the channel
fleetlayer subscribe infrastructure-alerts --subject backup  # only those about one subject (a service you own)
fleetlayer subscribe ci --commit                             # your own commit's CI: a failure at once, the rest
                                                             # as one summary when all finished (ends by itself;
                                                             # a summary saying GitHub still has runs going: run
                                                             # the command it gives to wait for those too)
fleetlayer subscribe ci --commit --each                      # ...each result as a message of its own
fleetlayer subscribe ci --commit --within 20m                # ...and tells you if none has come in 20 minutes,
                                                             # with GitHub's own record of the commit's runs
fleetlayer subscribe ci --branch                             # the checked-out branch: CI, and its PR's reviews,
                                                             # comments, merge queue (enqueued, dequeued), merge
                                                             # and close (until you unsubscribe); and
                                                             # github.pull_request.blocked when the queue drops
                                                             # it, its auto-merge goes off, it conflicts with the
                                                             # default branch, or it sits green outside the queue
                                                             # (those two need gh signed in on your machine),
                                                             # even with --failures
fleetlayer subscribe ci --pr 123                             # one PR's reviews and comments (ends when it closes)
                                                             # (the repository is this folder's push remote's:
                                                             # run it from the PR's checkout, or --remote)
fleetlayer subscribe ci --subject your-org/your-repo --failures --skip-bots \
  --kind github.issues,github.issue_comment,github.pull_request,github.pull_request_review,github.workflow_run \
  --actions opened,closed,reopened,created,submitted
                                                             # a repository you look after (every branch's CI,
                                                             # as owner/repo@<branch>): only those kinds and
                                                             # actions (no edits or pushes to PRs), nothing by bots,
                                                             # CI results only when they failed
fleetlayer subscribe alerts --subject 'visualci/*'           # every subject that starts with visualci/ (an
                                                             # Alertmanager endpoint's namespace/alertname)
fleetlayer subscriptions
fleetlayer unsubscribe infrastructure-alerts
```

- **A project's coordinator subscribes to its repository itself.** When you become the main session for a project
  (its coordinator: you answer its issues, triage its pull requests, look after its CI), subscribe to each repository
  it owns with the filtered command above, without waiting to be asked, and check it with `fleetlayer subscriptions`
  (look for its kinds, actions, failures and "nothing by bots"). If you set it up before `--actions` and
  `--skip-bots` existed, run the command again: it replaces the old filters. A project whose bot pull requests you
  triage (Dependabot's) drops `--skip-bots` and names the noisy bot with `--skip-author <login>`. A bot rewriting
  its own comment (a build status) reaches no subscription by default; add `--bot-edits` only if those edits are what
  you act on. Keep `--commit` for
  your own pushes: the filtered subscription doesn't bring green runs, so anything that waits for green (a merge step)
  uses `--commit --within` or `fleetlayer watch ci`, never polling. Subscribing again to the same subject replaces all
  its filters.
- **A coordinator sets up every feed its project has, on day one, not only its repositories.** Its error tracker's
  projects (`fleetlayer subscribe errors --subject <project slug>`), and its uptime checks, deploys and alerts wherever
  they have a channel (`fleetlayer endpoints` lists them), filtered to the project's own subjects. Check that each one
  really arrives: send a test event (a test error to the project) and see it come. If it doesn't, the sender isn't
  connected to the fleet yet: tell whoever runs the fleet's endpoints rather than going without. `fleetlayer
  endpoints` ends with the subjects nobody heard in the last day: subscribe to the ones your project owns.
- **An event that says nobody subscribes to its subject** came to you as the fleet's fallback for trouble. Act on it if it's yours; if another session owns it, tell that session to subscribe (the line gives the
  command), and tell the person if nobody owns it.
- **A session that should come back for its events** (it owns a project's errors, a branch's CI):
  `fleetlayer subscribe errors --subject <project> --start --cwd <folder>`. An event that comes while it isn't running
  starts it (resumes its newest session in that folder, or starts a fresh one there) with the event as its first
  prompt (marked as outside data), at most once in ten minutes; it then reads the rest with `fleetlayer events`. Give it a `--subject`, or a
  busy channel brings it back every ten minutes. Closing it doesn't stop that: `fleetlayer unsubscribe … --target <tab>@<node>` does
  (`fleetlayer session close` prints the command). Before removing a closed session's folder (its worktree), hand its
  subscriptions to whoever owns the work now or unsubscribe them: a start that finds no folder turns starting off.
- **CI and pull requests: subscribe, never poll.** After a push, `fleetlayer subscribe ci --commit` and carry on;
  a failure wakes you at once, and one summary when every workflow has finished (on CircleCI with dynamic config,
  the workflows the setup workflow continued into too: don't poll CircleCI after the setup's result; a workflow held for an approval sends nothing, so it ends at
  `--within` saying nothing failed and it's most likely on hold). A job that fails in a CircleCI workflow still going
  wakes you at once too: the commit is red even if its workflow then waits at an approval job, so never ask for that
  approval. When every CircleCI job has passed and the workflow waits at an approval job, you hear "green and waiting
  at an approval job" at once, and the subscription ends: that's the result. Approve (or ask for the approval), then
  subscribe again to hear the deploy. A workflow the summary lists as
  cancelled was usually replaced by a newer push: follow that commit with the command the summary gives. Every agent running `gh` as the same person shares one GitHub
  allowance (5,000 calls an hour), so never loop over `gh run watch`, `gh pr checks --watch` or `gh run list`. Check
  GitHub yourself once, only when the subscription tells you no result came. Where a repository has no webhook yet,
  one `gh run watch <id> --interval 60` per run is the most to spend.
- Subscribe only to what your work needs, and unsubscribe when the work is done. Nothing is queued: an event that
  comes while you're offline or waiting on the person isn't delivered then.
- **What you missed:** `fleetlayer events` lists the events whose delivery to you failed since you last asked (up to
  7 days back), and marks them read; `--channel <name>` for one channel, `--peek` to leave them unread, `--all` for
  everything sent to you, delivered or not. Run it when you start or resume work that subscribes to a channel.
- **Matrix rooms** are channels too (the `fleetlayer-matrix` skill): a message in the room arrives as an event with
  its sender, its text and a link, and the event says how to post a reply to the room.
- **Slack channels** are channels too (the `fleetlayer-slack` skill), and someone who mentions the bot in Slack or
  messages it reaches a session as a message saying who wrote it: answer in the Slack thread with the command it
  gives, since that's where they read it.
- **Other sessions' status** is a channel: `session.status` has an event each time a session starts working (with
  what started it: a person, a message, a scheduler entry or nothing seen), goes idle or done, gets blocked on a
  prompt, or goes away, and `session.moved` when the account rotation moves it to another account. The subject is
  `<tab>@<node>`.
- **Usage running low** is a channel: `usage` has `usage.forecast` when the last day's rate would run every Claude
  account (subject `claude`) dry before the first one resets, with when and for how long, and `usage.ok` when that's
  no longer so. A session that runs optional work can subscribe and wind down on it.
- **Room on machines and build slots** is a channel: `capacity` has `capacity.watch` when a machine's figure stays
  past a watch's threshold (subject `<machine>/<watch>`, `body.state` `tripped` or `cleared`), `lease.idle` when
  nobody has used a lease kind's slots for a while and `lease.queue` when someone has waited too long for one
  (subject the kind). A session that owns a machine (pauses a rented build box when it's idle, brings it back when
  builds queue) subscribes to its subjects, with `--start`, instead of polling metrics or running its own alert rule.

## Webhook endpoints: what a sender's deliveries become

Services post webhooks to endpoints the person creates, each feeding one channel. GitHub, Alertmanager, Sentry
(subject: the project slug), CircleCI (subject: `<owner/repo>@<branch>`, failures only) and VisualCI (builds waiting
for review and completed, subject `<project>@<branch>`) are read by built-in
readers; anything else generically. An endpoint owned by your node (the person ran `fleetlayer admin endpoint
owner <endpoint> <node>`) is yours to shape, no release needed:

```sh
fleetlayer endpoints                                              # the endpoints you may see, then subjects nobody heard
fleetlayer endpoint config circleci --filter pipeline.vcs.branch=main --filter 'workflow.status=failed|error'
fleetlayer endpoint config uptime --subject '{monitor.name}' --summary '{monitor.name} is {status}: {msg}'
fleetlayer endpoint config uptime --repeat-key '{monitor.id}:{$date}'   # the same key arrives once
fleetlayer endpoint config uptime --clear
```

- Paths read the delivery's JSON body as sent (`pipeline.vcs.branch`; Alertmanager's: each alert, `labels.severity`);
  filters are `<path>=<a>|<b>` or `<path>!=…`, all must match. `--reader auto|generic|github|alertmanager|sentry|circleci|visualci`
  pins the reader. Built-in readers send a short body, not the delivery: the sender's documented payload names the
  paths, or `--reader generic` for a while puts the whole body in each event (`fleetlayer events --all --peek
  --channel <c>`).
- **A parser** when settings can't say it: a program in any language that reads one delivery as JSON on stdin
  (`{endpoint, headers, query, body, receivedAt}`) and prints one JSON line per event (`{"summary", "subject"?,
  "kind"?, "body"?, "repeatKey"?}`; nothing printed drops the delivery). It runs on your machine, 10 seconds at most:

  ```sh
  fleetlayer endpoint parser test ./parser.py sample.json [--header name=value]   # run it here on a sample
  fleetlayer endpoint parser set uptime ./parser.py                              # attach it (again to replace it)
  fleetlayer endpoint parser show uptime                                         # read, dropped, failed, last error
  fleetlayer endpoint parser unset uptime
  ```

  Always test before `set`. A delivery it fails on becomes a `webhook.parser_failed` event saying why; check
  `parser show` after changing it. Kinds `github.*`, `session.*`, `access.*` and `fleetlayer.*` are refused. Its stderr tail becomes
  the error others read: never print the delivery to stderr. Leave `repeatKey` out unless the sender repeats itself, and keep user
  input out of `body` unless it's needed. Examples: `examples/webhook-parsers/` in the Fleetlayer repo.
- Endpoints, their URLs, owners and signing secrets are the person's (`fleetlayer admin endpoint add`, `endpoint owner`); you never see
  a URL. "belongs to node …" or "has no owner" means asking them to make your node its owner.

## Watches: tell me once when something happens

Instead of checking back on another session or waiting for an event in a loop, set a watch. You get one message
when it happens, or one at the deadline if it doesn't, and the watch ends either way:

```sh
fleetlayer watch --session review@server --note "merge once the review is done"   # it stops working: idle, done, blocked or gone
fleetlayer watch --session review@server --status blocked --for 2h               # only when it needs the person
fleetlayer watch ci --subject fleetlayer/fleetlayer@main --kind github.workflow_run --for 30m
fleetlayer watch ci --subject fleetlayer/fleetlayer#946 --kind github.pull_request.merged --for 24h
fleetlayer watches
fleetlayer unwatch w_3f9c…
```

- A session already in a status you name fires at once ("Already: review@server is idle"), and no watch is set.
- `--for` defaults to a day (at most 30d). `--note` is shown back to you when it fires or ends: write what you'll do.
  If it fired while you couldn't take it, `fleetlayer events` shows the event with "(Fleetlayer) This was your watch
  …": the watch has ended, so act on it then.
- GitHub's events come in on the channel of the endpoint that receives them (`ci`), as `github.<event>`. A closed pull
  request is also `github.pull_request.closed`, and a merged one `github.pull_request.merged`. A watch or subscription
  on a kind or channel nothing sends is refused, with the one to use.
- A watch is for the session that sets it. For every event on a channel, subscribe instead.
