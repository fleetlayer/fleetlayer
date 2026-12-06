# When GitHub says 5000/5000

Every agent session gets "HTTP 403: API rate limit exceeded" at once, `gh` stops working everywhere, and nothing
comes back until the hour turns over. One person's agents have used up that person's GitHub allowance between them.
This guide finds what used it, gets you through the hour, and moves the agents to webhooks so it doesn't happen again.

## What's going on

GitHub's REST API allows 5,000 requests an hour per user, not per token. Every token that acts as you shares that one
allowance: `gh` on your laptop, `gh` on a server signed in as you, a personal access token in a script, an OAuth app
acting for you. Ten agents on three machines all running `gh` as you draw from the same 5,000.

```sh
gh api rate_limit --jq '.resources | {core, graphql, search}'
```

- `core` is the REST allowance: `used`, `remaining` and `reset` (a Unix time; `date -d @<reset>` reads it). Asking
  for `rate_limit` doesn't count against it.
- `graphql` is a separate allowance (5,000 points an hour), so GraphQL calls (`gh pr view`, `gh pr list` and other
  commands that use it) can still work while REST is empty, and the other way round. `search` is separate too, and
  small (30 a minute).
- A conditional request is free: send `If-None-Match` with the `ETag` from the last answer, and when nothing changed
  GitHub answers `304 Not Modified` without counting it. A script that checks the same thing every few minutes
  should always do this.
- A GitHub App's installation token has an allowance of its own (5,000 an hour and more for large organisations),
  apart from any person's. So does the `GITHUB_TOKEN` inside GitHub Actions (1,000 an hour per repository).

GitHub doesn't say which token used what. To find the culprit, look at what's running: on each machine that has your
sign-in, `ps aux | grep -E 'gh (run|pr|api|search|issue)'` shows the commands in flight. A loop shows up as the same
command again and again, or as a `sleep` next to a `gh`. `GH_DEBUG=api gh <command>` prints the `X-RateLimit-*`
headers of each answer, to see what a single command costs.

What usually uses it:

- **Agents watching CI.** `gh run watch` asks every 3 seconds unless told otherwise, about 1,200 requests an hour for
  each run watched. `gh pr checks --watch` is the same. Four or five at once empty the hour.
- **Loops around `gh run list`**, written to find a run before watching it, that never stop.
- **A background worker sharing your token**: a catalog crawler, a research job going through issues in other
  repositories, a deploy script that checks main's CI every minute.

## Getting through the hour

Stop the loops (end the commands, or tell the sessions running them to), and wait for `reset`. Nothing else brings
the allowance back. Work that needs GitHub meanwhile can use GraphQL where a `gh` command does, or a different
account's token.

## Stopping it for good

**CI results come to the agent instead of the agent asking.** GitHub sends a webhook when each workflow run finishes,
and when a pull request is reviewed, commented on, merged or closed. Fleetlayer's control plane receives it and
delivers it to the session that pushed the commit, or to whoever subscribed to that branch or pull request.
[CI results to the agent that pushed](ci-results.md) sets it up: an endpoint, the webhook on each organisation, and
one line in the agents' shared instructions:

```sh
git push && fleetlayer subscribe ci --commit       # a failure at once, then one summary of the rest; ends by itself
fleetlayer subscribe ci --branch                   # the branch's CI and its pull request's reviews, comments and merge
fleetlayer watch ci --subject your-org/your-repo --kind github.release --for 2h   # tell me once, when it happens
```

A subscription costs GitHub nothing. If no result arrives within its time, the agent is told so, with GitHub's own
record of the commit's runs (one request), and only then checks for itself.

**Put it in the agents' instructions, plainly.** Agents poll because their instructions told them to watch CI. Replace
that rule with: subscribe after a push, never run a polling loop (`gh run watch`, `gh pr checks --watch`, loops over
`gh run list`), and check once only after a subscription says nothing came. Where a repository has no webhook yet,
allow one `gh run watch <id> --interval 60` per run at most. [Agent instructions](agent-instructions.md) covers where
those rules live.

**Give background workers their own allowance and a floor.** A worker that reads GitHub heavily shouldn't use a
person's token: give it a GitHub App installation token (its own allowance) or a separate account's. Either way, have
it read `X-RateLimit-Remaining` from each answer (or `gh api rate_limit` before a batch) and stop below a floor, such as
1,000, so it never takes the last of an allowance someone else needs. A deploy script that checks one thing on a
schedule sends `If-None-Match`, or better, subscribes to the event it waits for.

**Watch the webhooks too.** Once agents rely on webhooks, a webhook that stops delivering leaves them waiting. The
control plane's health shows a problem when a repository's pushes go unheard (two commits in a row with agents
waiting and nothing delivered), so an uptime check on `/healthz?strict` catches a missing or broken webhook. It
counts only repositories whose CI results have come in the last week (a repository whose CI is CircleCI, without
CircleCI's own webhook, never sends one), and any delivery from the repository (a pull request, a check suite)
clears it:
[Watch the pipe](ci-results.md).
