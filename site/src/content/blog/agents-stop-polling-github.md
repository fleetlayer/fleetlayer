---
title: My agents used up my GitHub API limit, so now CI comes to them
description: A handful of coding agents watching their CI runs can use up a person's whole GitHub API allowance in an hour. Here's how it happens, how to find what used it, and how Fleetlayer delivers CI results, reviews and merges to the agent that's waiting for them.
date: 2026-12-08
author: Nathan Broadbent
draft: false
---

One morning every agent in my fleet started failing at the same moment. Each one hit the same error from `gh`:

```
HTTP 403: API rate limit exceeded
```

Nothing worked until the top of the hour. The agents were on different machines, working in different repositories, and they had all run out together.

## One allowance, shared by everything that acts as you

GitHub gives each user 5,000 REST API requests an hour. It's per user, not per token. `gh` on my laptop, `gh` on the agents' server, a script with a personal access token: everything that acts as me takes from the same 5,000.

My agents' instructions told them to watch CI after every push, so they did. `gh run watch` checks every three seconds unless you tell it otherwise. That's over a thousand requests an hour for each run being watched. A few agents watching at once, plus a background job reading issues as me, emptied the hour without any one of them doing anything wrong.

The rule was written to make sure agents never sat idle while CI was already green or red. It did that, and it also guaranteed that they'd run out together.

## Finding what used it

`gh api rate_limit` shows what's left and when it resets. Checking it doesn't count against the limit. A few things worth knowing when you read it:

- GraphQL has its own allowance, so some `gh` commands keep working while REST is empty.
- A conditional request that comes back `304 Not Modified` is free. A script that checks the same thing on a schedule should send the last `ETag` every time.
- A GitHub App's installation token has an allowance of its own, apart from any person's. A worker that reads GitHub heavily belongs on one of those, not on your sign-in.

GitHub won't tell you which token used what, so look at what's running. On each machine with your sign-in, list the `gh` processes. A polling loop shows up as the same command over and over.

## Making CI come to the agent

What the agents were really waiting for was an event: this run finished, that pull request got a review, this one was merged. GitHub already sends all of these as webhooks. The work was getting each one to the right agent.

In [Fleetlayer](https://fleetlayer.ai), the control plane receives GitHub's webhooks and delivers each one to the sessions that subscribed to it. After a push, an agent runs one command and goes back to work:

```sh
git push && fleetlayer subscribe ci --commit
```

That subscribes to the exact commit, not the branch, which matters when several agents push to `main`: each one hears about its own commit. When a workflow finishes, the result arrives in the agent's session as a message a few seconds later, and it wakes the agent up if it was idle. Once every run of the commit has finished, the subscription ends by itself.

An agent with a pull request open subscribes to its branch instead, and hears the reviews, comments and the merge the same way:

```
Review changes_requested by alice on your-org/your-repo#123 (fix-login) "Fix the login form"
PR #123 merged on your-org/your-repo@fix-login "Fix the login form"
```

None of this costs a single API request.

## When a result never comes

A webhook can be lost. GitHub doesn't retry a delivery that failed, and a webhook can be switched off or never added to a new repository. An agent waiting on it would wait forever, so every commit subscription has a deadline. If nothing has arrived in time, the agent is told so, along with GitHub's own record of the commit's runs, fetched once. Only then does it check for itself.

Fleetlayer also watches the webhooks themselves. If two commits in a row from the same repository go unheard while agents wait on them, the control plane reports a health problem naming that repository, and the alert that watches its health fires. That's how a repository nobody added the webhook to shows up: you hear about it before anyone sits waiting.

## The instructions matter as much as the plumbing

The agents polled because their instructions told them to. Delivery only helps once the instructions change too, so mine now say: subscribe after a push, never run a polling loop, and check GitHub once, only after a subscription says nothing came.

If your agents share your GitHub sign-in, I'd look at their instructions today. The full setup, including the webhook events to turn on and how to catch a webhook that stops delivering, is in the guides: [CI results to the agent that pushed](/docs/guides/ci-results/) and [When GitHub says 5000/5000](/docs/guides/github-rate-limit/).
