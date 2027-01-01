# CI results to the agent that pushed

An agent pushes a branch and needs to know whether CI passed, so it can fix what failed or move on. The obvious way is
to have it watch: `gh run watch` until the run finishes. That works for one agent. With five or ten agents each
watching their own runs, it fails in a way nobody sees coming: they all poll GitHub as you, they use up your account's
API allowance together, and every agent gets "API rate limit exceeded" until the hour turns over.

There are three ways for the result to reach the agent, from simplest to best:

- **Polling**, done carefully: fine for a few agents.
- **A GitHub webhook routed by Fleetlayer** to the session that pushed the commit (or subscribed to the branch): no
  polling at all.
- **The notification email**, read by an email triage agent and forwarded to the right session, if you already run
  one.

## Polling, and what it costs

GitHub allows 5,000 API requests an hour per user, and every agent running `gh` as you shares them. `gh run watch`
checks every 3 seconds by default, about 1,200 requests an hour for each run being watched, so four or five agents
watching at once use up the hour. If agents poll, give them this in their shared instructions:

```sh
timeout 1020 gh run watch <run-id> --interval 60 --exit-status     # once per run; never a loop over gh run list
```

`gh api rate_limit` shows what's left and when it resets. A watcher still costs a request a minute and holds a
session while it waits; the next way costs nothing.

## A webhook to the session that pushed

GitHub can call a URL whenever a workflow run finishes. Fleetlayer's control plane receives it, reads which repository,
branch and commit it's about, and delivers it to the sessions subscribed to that commit or that branch. The agent that
pushed hears about its own build, success or failure, as a message in its own session, a few seconds after the run
ends.

**1. An endpoint on the control plane.** Make up a signing secret for GitHub, then your agent runs, on the control
control plane's machine:

```sh
openssl rand -hex 32 > github-secret
fleetlayer admin endpoint add --label github --channel ci --secret-file github-secret
# prints /hooks/<id>/<secret>, once
```

The path includes a secret, so treat the whole URL like a password; keep it and the signing secret in your password
manager. With `--secret-file`, a request must also carry GitHub's signature of its body
(`X-Hub-Signature-256`) made with that secret, or it's refused. `fleetlayer admin endpoint secret <id>
--secret-file …` adds one to an endpoint you already have.

**If the URL leaks** (it ended up in a log, a screenshot or a chat), give the endpoint a new one. 
`fleetlayer admin endpoint list` shows each endpoint's ID, and `endpoint rotate <id>` prints a new
`/hooks/<id>/<secret>` once. The old URL answers 404 at once, and the label, channel, signing secret and settings stay.
Deliveries fail until GitHub has the new URL; its Recent Deliveries tab can send them again. For no gap at all, add a
second endpoint with the same `--secret-file`, repoint GitHub to it, then `endpoint remove <old id>`.

To repoint a webhook with `gh`, send the whole config, because a `PATCH` of `config` replaces all of it, then ask
GitHub to ping it:

```sh
gh api -X PATCH repos/your-org/your-repo/hooks/<hook-id> -f config[url]="$NEW_HOOK_URL" \
  -f config[content_type]=json -f config[secret]="$(cat github-secret)"
gh api -X POST repos/your-org/your-repo/hooks/<hook-id>/pings
```

The ping's result shows in Recent Deliveries: it should be 200.

**2. Expose only the hooks listener.** The control plane listens for webhooks on a port of their own (`--hooks-listen`,
7601 by default), apart from its API. Put just that one behind a public HTTPS address: a Cloudflare Tunnel, or a
route on your reverse proxy that sends only `/hooks/` there (and `/healthz`, if you want an uptime check of it).
Nothing else of the control plane should be public.

**3. Add the webhook in GitHub.** In the repository (or the organisation) settings, under Webhooks: the public URL
with the path from step 1, content type `application/json`, the signing secret as the webhook's **Secret**, and these
events: **Workflow runs** (CI results), **Pull requests**, **Pull request reviews**, **Pull request review
comments**, **Issue comments** (reviews, comments, merges and closes), **Check suites** (CI that another app reports,
such as CircleCI's GitHub checks) and **Releases**. One webhook on the organisation covers every repository in it,
today's and tomorrow's; a repository's own webhook covers only that one. An agent with admin rights can add it with
`gh api` instead (an organisation's needs the `admin:org_hook` scope: `gh auth refresh -s admin:org_hook`):

```sh
gh api orgs/your-org/hooks -f name=web -F active=true \
  -f 'events[]=workflow_run' -f 'events[]=pull_request' -f 'events[]=pull_request_review' \
  -f 'events[]=pull_request_review_comment' -f 'events[]=issue_comment' -f 'events[]=check_suite' \
  -f 'events[]=release' \
  -f config[url]="$HOOK_URL" -f config[content_type]=json -f config[secret]="$(cat github-secret)"
```

For one repository, the same call to `repos/your-org/your-repo/hooks`. Every agent's pushes have to land in a
repository with a webhook, or their results never arrive: list the organisations and personal repositories your
agents push to, and give each one.

**4. Agents subscribe after they push.** Put this in their shared instructions (`AGENTS.md`):

```sh
git push && fleetlayer subscribe ci --commit
```

No polling is needed, not even as a fallback: the subscription has a deadline. If no result has come within 45
minutes of the last time one of the commit's runs started (`--within 20m` to change it; set it a little over your CI's
usual time, and longer for a pipeline that runs past 45 minutes), the agent is told so and the subscription ends:

```
No ci result for your-org/your-repo@1a2b3c4 within 20 minutes (CI still pending as far as Fleetlayer heard). A result
can be lost (GitHub doesn't retry a delivery that failed), so check it yourself, once: gh api
"repos/your-org/your-repo/actions/runs?head_sha=1a2b3c4…" (or the CI service's own page). This subscription has
ended; subscribe again (fleetlayer subscribe ci --commit 1a2b3c4) to keep waiting.

GitHub's own record, checked just now: CI: success, Site: success, macOS: in progress.
```

The last line is the agent's node asking GitHub once, just before the message reaches the agent: anonymously for a
public repository, or with that machine's own `gh` sign-in for a private one (the control plane holds no credentials,
so it can't). Without either, it says GitHub couldn't be asked. It's one request per subscription, never a loop.

That covers every way a result goes missing before it reaches Fleetlayer: a delivery GitHub sent while the control
plane was restarting (GitHub gets an error and never retries), a webhook that was switched off, a workflow that never
reports. A result Fleetlayer has but couldn't hand to the agent (its machine's link was down for a moment, or the
control plane was restarting) is tried again every minute for as long as the subscription would have waited, and the
subscription ends only once the commit's last result, or its summary, has reached the agent.

A run's start can go missing as well, and then no deadline is waiting on it. GitHub tells of each run's start once, so
a run that started while the control plane was restarting, and then waits in line behind another run of its workflow,
says nothing until it starts, perhaps after every other run of the commit has finished. So when a commit subscription
finds nothing pending though some results are in, and when its summary is about to go out, the agent's node asks
GitHub once which of the commit's runs are still going. A new subscription waits for those too; a summary ends with a
line naming them:

```
GitHub still has CI (queued), main macOS build (pending) going for this commit, which this subscription didn't wait
for: wait for them with fleetlayer subscribe ci --commit 1a2b3c4d5e6f…
```

Subscribing again then waits for them, as it does for any run it heard start.

`--commit` reads the repository from the remote you push to (the branch's `pushRemote`, `remote.pushDefault`, the
branch's upstream, else `origin`, so a fork's checkout names the fork; `--remote <name>` picks one) and the commit
from `HEAD` (or give one: `--commit <rev>`), and subscribes to `<owner/repo>@<sha>`. This is what makes it work when every agent pushes to the same
branch: results for `main` go to whoever pushed that commit, not to every session on `main`. The command says what it
found:

```
Subscribed to ci for your-org/your-repo@1a2b3c4.
Completed so far: Site success.
Pending: CI. A failure arrives as a message at once; the rest as one summary when every run has completed.
```

A failure (failed, timed out, didn't start) arrives the moment its run ends. Everything else is gathered: once every
run of the commit has finished, the agent gets one message saying what passed, what failed and what was cancelled:

```
ci for your-org/your-repo@1a2b3c4 is done: passed: Lint, Site; failed: CI. This subscription has ended.
```

A skipped run isn't named, and nor is a run its own workflow replaced (a cancelled run whose next run passed). A run
cancelled with no later run of its own usually means someone pushed on top: the summary names that newer commit and
the command to follow it (`fleetlayer subscribe ci --commit <sha>`). `--each` sends every result as a message of its
own, successes included, as earlier releases did.

A commit subscription ends by itself. The control plane tracks every run of the commit (GitHub tells it when each is
requested), and once none is pending, the summary is sent and the subscription is removed. Results that came before
the agent subscribed (a 30-second docs build) are listed in the command's output, not sent again; with `--each`
they're sent straight away. If everything has already finished, the command lists the results and the subscription
waits five more minutes for a re-run (`gh run rerun` and then subscribing: GitHub's word that the
new attempt started can come a moment after), then ends quietly. A re-run's start gives the subscription its whole
wait again. Runs are remembered for a day.

A failure (and with `--each`, each result) arrives as one message, marked as outside data:

```
CI failure on your-org/your-repo@main 1a2b3c4 "Fix the login form" https://github.com/your-org/your-repo/actions/runs/123
```

followed by the details (workflow, conclusion, branch, commit, run URL, attempt). A `cancelled` result usually means
someone pushed on top, and a workflow that cancels older runs stopped this one: the agent subscribes to the newer
commit the summary names. Sessions never get GitHub's raw
payload, which is long and full of URLs (a ping's includes the webhook's own URL, secret path and all): other GitHub
events arrive as a short summary of the same fields (a commit status, which CircleCI and others send per job,
keeps its `context` and `state`; a pull request its `number` and whether it `merged`), a ping as one line, and the endpoint's secret is removed from
anything delivered. Only completed runs are delivered;
`endpoint add --all-actions` delivers `requested` and `in_progress` too. GitHub's workflow run events don't list the
jobs, so the message names the workflow, not which job failed: the agent opens the run (`gh run view <id>
--log-failed`, one API call) to see why.

An agent working on a branch with a pull request subscribes to the branch, and that subscription stays until it's
removed. It hears the branch's CI and the pull request's reviews, review comments, comments, merge and close:

```sh
fleetlayer subscribe ci --branch                   # the branch checked out here; --branch <name> for another
fleetlayer subscribe ci --pr 123                   # only the pull request: ends by itself when it's merged or closed
```

Each arrives as one line, with the reviewer's or commenter's words (the start of them) in the details:

```
Review changes_requested by alice on your-org/your-repo#123 (fix-login) "Fix the login form" https://github.com/…
Comment by bob on your-org/your-repo#123 (fix-login) "Fix the login form" https://github.com/…
PR #123 merged on your-org/your-repo@fix-login "Fix the login form" by alice https://github.com/…
```

GitHub's event for a comment on a pull request doesn't name its branch; the control plane remembers each pull
request's branch from its own events, so a comment reaches the branch's subscribers once it has seen the pull
request opened, pushed to or reviewed since the webhook was added. `--pr` never depends on that. It takes the
repository from the folder you run it in (its push remote), and refuses a number that repository has no pull request
for, so run it from the pull request's own checkout. A release arrives
as `Release v1.2.0 published on your-org/your-repo …`.

A pull request that stops on its way to merging fails no check, so these subscriptions also hear
`github.pull_request.blocked`, whatever their filters: the merge queue dropped it, its auto-merge was switched off, it
now conflicts with the default branch, or it has sat green with auto-merge on outside the queue for five minutes.
GitHub sends no webhook for the last two, so the agent's machine asks GitHub once per push to the default branch, with
its own `gh` sign-in ([Pull requests that can't merge](../events.md#pull-requests-that-cant-merge)).

A session that looks after a whole repository (answers its issues, triages its pull requests) subscribes to the
repository itself, and hears every event of it: each workflow run, every pull request on any branch, and, with
**Issues**, **Discussions** and **Discussion comments** added to the webhook's events, each issue and discussion
opened or commented on, with the start of what was written:

```sh
fleetlayer subscribe ci --subject your-org/your-repo
```

That's a lot: each merge to main brings one message per workflow, every push to an open pull request brings one
(`synchronize`), and a bot that edits its own comment on each build brings one per edit. A session that answers issues
and triages pull requests usually wants what people say and only failed CI, so it narrows the subscription:

```sh
fleetlayer subscribe ci --subject your-org/your-repo --failures --skip-bots \
  --kind github.issues,github.issue_comment,github.pull_request,github.pull_request_review,github.workflow_run \
  --actions opened,closed,reopened,created,submitted
```

- `--kind`: only those kinds of event.
- `--failures`: CI results only when they failed, timed out or didn't start; other kinds as they come.
- `--actions`: only events with those GitHub actions, so edits (`edited`) and pushes to a pull request
  (`synchronize`) stay out while openings, closes, new comments and submitted reviews come. An event without an
  action still comes, and CI results go by `--failures` alone.
- Without any filter, a bot's edits of its comments (a CI or review bot rewriting its status comment on each
  build) don't come: they'd wake you with nothing new to act on. `--bot-edits` asks for them; the bot's new comments
  always come.
- `--skip-bots`: nothing a bot did or wrote (a GitHub user of type Bot, or a login ending in `[bot]`): its comments
  and their edits, and its pull requests. CI results still come, even for a bot's push. A project that wants to hear
  Dependabot's pull requests leaves it out and names the noisy one with `--skip-author <login>` instead (repeat it,
  or a comma list; case ignored).

A project's coordinator, the session that looks after it, sets this up itself as soon as it takes the role, for each
repository the project owns: the `fleetlayer` skill tells agents to, so nobody has to remind them. It keeps
`fleetlayer subscribe ci --commit` for its own pushes, since the filtered subscription leaves out green runs, and
anything that waits for green (merge when CI passes) uses `--commit --within` or `fleetlayer watch ci --subject
your-org/your-repo@<branch> --kind github.workflow_run --for 30m`. The same goes for the project's other feeds: its
error tracker's projects on the errors channel ([monitoring](monitoring.md)), and its uptime, deploy and alert
channels, each checked with a test event when it's set up.

Subscribing again to the same subject replaces all its filters (one left out is cleared), and `fleetlayer
subscriptions` shows them. GitHub Actions'
own check suites never reach a subscriber, filtered or not: the workflow runs they're made of already have.

Subscriptions are kept by `<tab>@<node>`, so they survive restarts.

**5. A home for failures nobody heard.** CI that failed on a repository's default branch with nobody subscribed (a
commit whose agent didn't subscribe) goes to a fallback session. Nothing else does: a success, another branch's
result, a pull request, review, comment, issue or check suite nobody subscribed to, and every webhook's ping are kept
(a later subscription to the commit still gets its results, and `fleetlayer events --all` shows them) and go nowhere,
so hooking many repositories doesn't flood that session. That holds when a watch heard the event too, or a
subscriber that may not read it: the fallback still gets only failures on a default branch. A `cancelled` run isn't a failure: on the default branch
it's usually a newer push taking over:

```sh
fleetlayer admin fallback ci planning@laptop
```

When several projects share a channel, give each organisation or repository its own home, so its failures reach the
session that owns it rather than the fleet's general one. The closest pattern wins (the subject itself, then its
whole repository, then the longest prefix), before the channel's own fallback, and the delivery says it came as that
fallback:

```sh
fleetlayer admin fallback ci visualci@agents --subject 'your-org/*'       # every repository of the organisation
fleetlayer admin fallback ci docs@agents --subject your-org/docs          # one repository, ahead of the prefix
fleetlayer admin fallback ci --subject 'your-org/*' --none                # remove it
```

A repository with a session of its own (one that answers its issues, or owns its releases) needs no setting: that
session subscribes to the whole repository, with `--start` if it should come back for an event while it isn't running
(`fleetlayer subscribe ci --subject your-org/your-repo --start --cwd <its folder>`), and hears everything there,
claimed or not.

Then nobody polls, and the API allowance is left for real work. `fleetlayer subscriptions` lists who's listening to
what; `fleetlayer unsubscribe ci --subject …` ends a branch subscription when the branch is merged. More on channels
and subscriptions is in [Watch, steer and message your agents](day-to-day.md).

**6. Watch the pipe.** The control plane notices pushes nobody heard about: when commit subscriptions to two
different commits of a repository in a row end with not one run delivered for either, its health (`/healthz`;
`/healthz?strict` fails, so the uptime check that alerts on it fires) shows a problem naming the repository, until the
repository's next delivery clears it. It counts only repositories whose CI results have come in the last week, so it
catches a webhook that was switched off or started failing, from the agents' own pushes, with no request to GitHub. A
repository that never had a webhook (or whose CI reports only elsewhere) never shows it: the subscription's own
deadline tells the agent instead. A repository whose pushes start no workflow at all (only paths a workflow skips) can
show it too. Two more checks catch the rest: an uptime check of the public `/healthz` (the listener is up and
reachable), and a scheduled job that reads the webhook's last delivery (`gh api repos/<repo>/hooks/<id>`, the
`last_response.code` field) and fails when it isn't 200 (GitHub reached it, and it took the delivery). A hook that has
never delivered has no code yet; treat that as fine only until the first push.

## CircleCI

CircleCI's own webhooks (`workflow-completed`, `job-completed`) are read the same way: put the CircleCI endpoint on the
same channel as GitHub's (`fleetlayer admin endpoint add --label circleci --channel ci --secret-file …`), and the
agent that pushed hears its workflows' results through the same `fleetlayer subscribe ci --commit`: a failure at once,
the rest in the commit's summary. CircleCI says nothing when a workflow starts, so the subscription can't know how many
are coming: after a workflow's result it waits 15 minutes for the pipeline's others, then sends the summary and ends. A
job is passed on only when it fails, but every job's result counts: it says its workflow is running, so a workflow
rerun or a second pipeline on the same commit (rerun from failed, a watchdog that cancels and restarts one) is waited
for from its first job's result when the commit has already reported a workflow of that name, its subscriptions
getting their whole time again. A first workflow isn't, since a job's result can't say whether its workflow is held by
an approval job.

A project with dynamic config starts each pipeline with a setup workflow, which generates the real config and continues
the pipeline into it. CircleCI's webhooks don't mark a setup workflow, so Fleetlayer knows one by its name: `setup`, or
`setup` with `workflow`, `wf`, `config` or `dynamic` (`setup-workflow`, `setup_config`, `dynamic-setup`). A setup
workflow with another name (cigen calls its setup workflow `main`) is known by what comes after it: CircleCI makes the
workflows it continues into only once it has stopped. So a job's result from a workflow made after another workflow of
the same pipeline succeeded and stopped counts as a continued workflow's. That needs the webhook's **Job completed**
event, and a first job that finishes within 15 minutes of the setup's result. When a setup
workflow succeeds, the commit's subscriptions keep waiting their whole `--within` (45 minutes unless you say) for the
workflows it continued into, however long the first of them takes, and the summary names them all. If none reports in
that time, the session is told what it still waited for and checks CircleCI itself, once. CircleCI sends nothing while
a workflow waits for an approval job (a hold before a deploy, say), not even when every job before it has passed, so
when only CircleCI's workflows are left and nothing failed, that message says so: nothing failed, and the workflow is
most likely on hold for an approval.

A commit's GitHub statuses tell more, when GitHub's webhook sends them to the same channel (the **Statuses** event).
CircleCI posts each job there, an approval job as pending and "on hold". As soon as a job is on hold and every other
CircleCI job of the commit has passed, with nothing failed and no other run still going, the subscribers hear "green
and waiting at an approval job", with its name. That's the result they waited for, so the subscription ends: after the
approval, subscribe again to hear the deploy. A hold whose status a pipeline later patches to success, so the pull
request's checks read green, still counts as on hold until CircleCI says it was approved.

A workflow can also reach its approval job after some of its jobs failed, and then it never reports either. So each
failed job reaches the commit's subscribers at once, as a failure that names the job and its workflow. When the
subscription ends, a failed job of a workflow that hasn't reported makes the commit failing, never "nothing failed":
the deadline's message names the failed jobs, and so does the summary after the pipeline settles. A job that failed
and then passed on a retry doesn't count once its workflow reports success. This needs the webhook's **Job completed**
event: with **Workflow completed** alone, such a failure reaches nobody until someone looks. A pipeline that always ends at a hold settles sooner with a shorter `--within`. A setup workflow with
another name, whose continued workflow's first job takes longer than 15 minutes, is taken for an ordinary workflow, so
the summary comes 15 minutes after it: rename it to one of those. In CircleCI, the webhook is a project setting (Project Settings, Webhooks), with
the events **Workflow completed** and **Job completed**.

## The notification email, through a triage agent

GitHub also emails you when a workflow run fails. If an email triage agent already reads your mail, it can treat those
emails the same way: recognise a CI failure, work out which session owns that repository and branch, and forward it
there with `fleetlayer msg send`, instead of leaving it in your inbox. This needs no public endpoint and no webhook
settings, and it covers repositories where you can't add a webhook. It's slower than a webhook (email takes a minute
or two) and depends on the triage agent's judgement for the routing.

[Quietdeck](https://quietdeck.ai), a control deck built on Fleetlayer, does this today. Its triage agent reads the CI
failure email, judges which session owns that repository or branch (from the sessions' summaries and what it knows),
and proposes a card with a forward action; it can also resume an ended session, or start a new one. By default you
approve each forward. A rule you make, together with the project's policy allowing forwards, lets routine ones go out
automatically, and those still show in the deck's timeline. Nothing in it is CI-specific: you set up a deck, its
runner and a triage agent ([getting started](https://quietdeck.ai/getting-started/)).

While an agent is fixing CI, a lease can keep the failure emails out of your inbox until it's done. With a
`gmail-filter` kind set up in Fleetlayer's [leases plugin](../plugins/leases.md), the agent asks for a filter, you
approve that filter once, and the service that owns your filters creates it when the lease starts and removes it when
the lease ends:

The account is one the filter service takes (`fleetlayer lease list --kind gmail-filter` shows them; any other is
refused):

```sh
fleetlayer lease acquire gmail-filter --reason "Fixing the build and watching CI myself" \
  --payload '{"account":"<account>","query":"from:notifications@github.com"}'
```

A triage agent reads strangers' email, so give it its own Unix user and limit whom it may message:
[Run an agent that reads strangers' text](untrusted-input.md).

## Which to use

| | Polling | Webhook | Email |
|---|---|---|---|
| Setup | none | an endpoint, a public hooks address, a webhook per repo or org | a triage agent |
| Speed | up to the interval | seconds | a minute or two |
| Cost | API requests from every watcher | none | the triage agent's tokens |
| Works for repos you don't admin | yes | no | yes |
| Reviews, comments, merges | more polling | yes | if the emails come |

Most fleets end up with webhooks for their own repositories and polling (at 60 seconds) as the fallback where they
can't add one.

## When it doesn't work

- **"API rate limit exceeded" in every session:** too many watchers, or a worker reading GitHub heavily as you.
  [When GitHub says 5000/5000](github-rate-limit.md) walks through it.
- **"names a commit by a short sha":** a subscription to `<owner/repo>@1a2b3c4` would never match, so it's refused.
  Use `--commit`, which reads the full sha.
- **A health problem says nothing was delivered for a repository:** its webhook was switched off, removed or is
  failing. Check its Recent Deliveries, or add it again (step 3).
- **The webhook fires but no session hears it:** check the subject. `fleetlayer subscriptions` shows what each session
  subscribed to; it must be exactly `<owner/repo>@<branch>`, or `<owner/repo>@<full 40-character sha>` (a short sha
  matches nothing: use `--commit`). Events nobody subscribed to go to the fallback, if there is one.
- **GitHub shows 401:** the signature didn't verify: the webhook's Secret in GitHub and the endpoint's
  `--secret-file` differ. Set them to the same value.
- **A commit subscription never ends:** a workflow started by another workflow (`on: workflow_run`) that begins after
  the others finished starts a new wait, and one whose `requested` event never arrived isn't known to be pending, so it
  ends early. Either way the subscription is gone after a day.
- **GitHub shows the webhook failing:** its Recent Deliveries tab shows the response. A 404 means the path is wrong;
  no response means the hooks listener isn't reachable from the internet.
- **The same result arrives twice:** it shouldn't: deliveries are de-duplicated by GitHub's delivery ID. If a
  session subscribed to both the branch and the commit, it gets the result once; two sessions subscribed to the same
  branch both get it.
