# Usage: burn rate and forecasts

Every Claude account's limits fill at their own pace, and with several accounts and dozens of agents it's hard to
tell whether the week will last. Fleetlayer keeps a history of each account's usage and works out:

- **how fast each account is being used**: its burn rate now (the last two hours) and its running average (the last
  day), in points of the window an hour;
- **when each runs out** at that rate, for its 5-hour window, its week and each model's week, and whether that's
  before the window resets;
- **when all your accounts run dry together**, stepping forward with each account's reset topping it up again, and
  how long you'd be without until the first one comes back;
- **a warning in advance**, as an event, when the last day's rate would run them all dry before they're topped up;
- **how many tokens your agents use** an hour, and what the same work would cost on the API: now, over the last day,
  until the next reset, and for the hours when every account is empty (what an account with API extra usage would
  spend).

It's built from the `claude.usage` readings the [Claude accounts hub](guides/claude-accounts.md) and every session
already publish, and the `claude.tokens` totals each machine's Claude accounts plugin counts from its sessions'
transcripts, so there's nothing to set up beyond that. Codex's and pi's readings (`codex.usage`, `codex.tokens`,
`pi.tokens`, from [their harness plugins](harnesses.md)) get the same treatment, each harness as a pool of its own; an
account with token totals and no limits (an API key) shows its spend alone.

## Where to see it

- **The dashboard's Usage page** starts with each harness's pool: how much of the week is left, how fast it's going,
  when it runs dry and for how long, tokens and their API cost an hour, and charts of the last week (the rate solid,
  the day's average dashed). Each account's row adds a line of its week and when it runs out.
  `fleetlayer-dashboard demo` shows a made-up week.
- **The phone app's Usage tab** shows the same for your accounts together.
- **`GET /v1/usage/trend`** on the control plane (below) has it all for anything else, and the `usage` channel's
  events warn you.

## The warning

When the forecast at the last day's average rate says every account of a harness runs out at least an hour before
the first one resets, the control plane publishes **`usage.forecast`** on the `usage` channel, once:

> At the last day's rate, every claude account runs out in 1 day 4 hours (2026-12-02T09:10:00Z); the first one is
> back 2026-12-03T12:00:00Z, 27 hours later.

When the forecast recovers (a reset, a bigger plan, a quieter day), **`usage.ok`** follows, once. Its `body` carries
the pool's figures: `left`, `capacity`, `ratePerHour`, `avgPerHour`, `atAvg {dryAt, backAt, gapHours}`. Subscribe a
session that should act on it (`fleetlayer subscribe usage`), or route the channel to your alerts. Only the control
plane publishes on `usage`.

## How it's worked out

- **History.** The control plane keeps every usage reading it receives: one per account and source node every five
  minutes, sooner when a figure changes, for 14 days; after that, one an hour, for 400 days. Plan changes (an account's
  `tier` in `claude.signin_age`) are kept too.
- **One series per account.** Several nodes report the same account (the hub's poll every five minutes, each session as
  it goes), and their whole percentages differ by one now and then. In each five minutes the hub's poll counts when it's
  less than 15 minutes old, otherwise the newest report.
- **Stretches.** A reset, a figure that drops or a plan change starts a new stretch: rates never mix two weeks, and a
  bigger plan (where 100% now means more) starts its slope afresh.
- **Rates** are least-squares slopes within the stretch: over the last two hours for the rate now (needing at least half
  an hour of it), over the last day for the average (needing an hour).
- **Tokens.** Each machine's `claude.tokens` reading is a running total per account and model since it started
  counting (`since`): input, output, cache writes and cache reads, from the assistant messages in the transcripts of
  the sessions the account rotator has on that account (a subagent's too). The control plane adds up the rises across
  machines; a new `since` starts afresh, so a restart neither loses nor double counts. A session the rotator doesn't
  know isn't counted.
- **Cost** is the API list price of those tokens (or the harness's own `costUsd`, as pi gives); a model without a price
  is named in `unpriced` and left out of the cost. It's what the same work would cost on the API, not what a
  subscription costs.
- **The pool.** Points left across all accounts (each account's week is 100), drained at the sum of their rates, the
  account that resets first used first, since what's left of it is lost at its reset anyway.

## `GET /v1/usage/trend`

`?since=7d` (or `24h`, `30d`; 7 days when absent, 400 at most) sets how far back the series go. The same tokens as
[`/v1/readings`](dashboard.md#what-it-reads) work, under the same rules: with a delegate token and `Fleetlayer-Person`,
only the readings of nodes that person may `read`.

```json
{"now": "2026-12-01T06:00:00Z", "since": "2026-11-24T06:00:00Z",
 "accounts": [{"kind": "claude", "key": "<account uuid>", "email": "…", "number": 3, "tier": "default_claude_max_20x",
   "windows": {
     "sevenDay": {"pct": 89, "resetsAt": "…", "ratePerHour": 1.4, "avgPerHour": 0.9, "runsOutAt": "…",
                  "beforeReset": true},
     "fiveHour": {…}, "models": {"Fable": {…}}},
   "binding": "sevenDay",
   "plans": [{"at": "…", "tier": "default_claude_max_5x"}, {"at": "…", "tier": "default_claude_max_20x"}],
   "series": [{"at": "…", "sevenDay": 87, "fiveHour": 12, "rate": 1.2, "avg": 0.9,
               "tokens": 2100000, "tokensAvg": 1800000, "cost": 11.4}],
   "tokens": {"perHour": 2100000, "avgPerHour": 1800000, "costPerHour": 11.4, "avgCostPerHour": 9.8,
              "unpriced": []}}],
 "fleets": {"claude": {"accounts": 5, "capacity": 500, "left": 61, "ratePerHour": 3.1, "avgPerHour": 2.2,
   "nextResetAt": "…",
   "atRate": {"dryAt": "…", "backAt": "…", "gapHours": 19, "apiCost": 216.6},
   "atAvg": null,
   "tokensPerHour": 6300000, "avgTokensPerHour": 5100000, "costPerHour": 31.2, "avgCostPerHour": 26.0,
   "apiCostToNextReset": 1092.0,
   "series": [{"at": "…", "left": 70, "accounts": 5, "rate": 3.0, "avg": 2.1, "tokens": 6000000,
               "tokensAvg": 5000000, "cost": 30.1}]}}}
```

- Rates are points of the window an hour. A rate is `null` until there's enough of the stretch to tell.
- `runsOutAt` uses the rate now, or the average without one; `beforeReset` says whether that's before `resetsAt`.
  `binding` names the window that runs out first before its reset (`sevenDay`, `fiveHour`, `model:<name>`), if any.
- A window whose reset has passed shows `pct` 0 and its next reset until a new reading comes.
- `atRate` and `atAvg` are the pool's forecast at the rate now and at the day's average: `null` when it lasts eight
  days. Their `apiCost` is the API cost of the gap at the matching dollars an hour.
- Tokens are an hour's worth (two hours for the rate now, a day for the average); dollars likewise.
  `apiCostToNextReset` is the day's average cost an hour until the pool's next reset.
- Each series has at most about 300 points.
