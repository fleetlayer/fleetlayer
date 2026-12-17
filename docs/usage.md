# Usage: burn rate and forecasts

Every Claude account's limits fill at their own pace, and with several accounts and dozens of agents it's hard to
tell whether the week will last. Fleetlayer keeps a history of each account's usage and works out:

- **how fast each account is being used**: its burn rate now (the last two hours) and its running average (the last
  day), in points of the window an hour;
- **when each runs out** at that rate, for its 5-hour window, its week and each model's week, and whether that's
  before the window resets;
- **when all your accounts run dry together**, at the pace of the last 3 days, stepping forward with each account's
  reset topping it up again, and how long you'd be without until the first one comes back;
- **a warning in advance**, as an event, when that pace would run them all dry before they're topped up;
- **how many tokens your agents use** an hour, and what the same work would cost on the API: now, over the last day,
  until the next reset, and for the hours when every account is empty (what an account with API extra usage would
  spend).

It's built from the `claude.usage` readings the [AI auth hub](guides/ai-accounts.md) and every session
already publish, and the `claude.tokens` totals each machine's ai-auth plugin counts from its sessions'
transcripts, so there's nothing to set up beyond that. Codex's and pi's readings (`codex.usage`, `codex.tokens`,
`pi.tokens`, from [their harness plugins](harnesses.md), and `codex.usage` for each ChatGPT sign-in the AI auth hub
holds) get the same treatment, each harness as a pool of its own; an
account with token totals and no limits (an API key) shows its spend alone.

## Where to see it

- **The dashboard's Usage page** starts with each harness's pool: how much of the week is left, how fast it's going,
  when it runs dry and for how long, tokens and their API cost an hour, and charts of the last week (the rate solid,
  the day's average dashed). Each account's row adds a line of its week and when it runs out. The Sessions page's
  Models tab counts the running sessions on each model, beside each account's allowance for that model, and its
  Change settings panel moves the ones you tick to another model when one model's limits run low ([Changing a running
  session's model](harnesses.md#changing-a-running-sessions-model)).
  `fleetlayer-dashboard demo` shows a made-up week, as does [demo.fleetlayer.ai](https://demo.fleetlayer.ai/).
- **The phone app's Usage tab** shows the same for your accounts together.

The dashboard's Usage page and the phones' Usage tab show up once a second account is seen: with one there's nothing
to compare yet. The dashboard's page is at `/usage` before that too.
- **`GET /v1/usage/trend`** on the control plane (below) has it all for anything else, and the `usage` channel's
  events warn you.

## The warning

When the outlook says every account of a harness runs out at least an hour before the first one resets, the control
plane publishes **`usage.forecast`** on the `usage` channel, once:

> At the last 3 days' pace, every claude account runs out in 1 day 4 hours (2026-12-02T09:10:00Z); the first one is
> back 2026-12-03T12:00:00Z, 27 hours later.

When the forecast recovers (a reset, a bigger plan, a quieter day), **`usage.ok`** follows, once. Its `body` carries
the pool's figures: `left`, `capacity`, `ratePerHour`, `avgPerHour`, `pacePerHour`, `outlook {dryAt, backAt,
gapHours}`. Subscribe a
session that should act on it (`fleetlayer subscribe usage`), or route the channel to your alerts. Only the control
control plane publishes on `usage`.

## Pausing optional sessions

Give a session a **tier** and it pauses by itself when usage runs low, then carries on after the reset: a second
queue worker that only runs while there's plenty, a nightly tidy-up that can wait. Sessions without a tier never
pause; that's every session until you choose.

```sh
fleetlayer session start --tab worker-2 --cwd ~/src/app --tier 1 --prompt "Work the queue"
fleetlayer session tier worker-1@server 2        # a running session; `none` takes the tier away
fleetlayer session unpause worker-2@server       # carry one on now, until usage next drops below its threshold
```

A tier pauses when the share of the week left across its harness's accounts (the pool on the Usage page) drops
below its threshold. Tier 1 pauses first:

| Tier | Pauses below | Also pauses when |
|---|---|---|
| 1 | 30% left | the outlook runs every account dry before the first one resets (`usage.forecast`) |
| 2 | 15% left | |
| 3 | 5% left | |

It carries on once the pool is 5 points above the threshold again, which in practice means a reset. A session may lower
its own tier, or give itself one; raising it, taking it away or unpausing itself needs `close` on it, as setting
another's does, so an agent started at tier 2 can't make itself tier 9. A start on another node that names a tier
(`fleetlayer session start --on … --tier`) is approved with it: the approval shows the tier, and the same start with
another tier is asked again.

**What pausing does.** The session gets a notice from the control plane, which reaches it even while it waits on its
person: usage is low, park your work now (commit, note where you are) and stop. It shows as "Saving usage" at once on the dashboard and the phone, in grey: usage is left, and the tiers keep it
for other sessions. That differs from "Out of usage", where every account is spent. If it's
still working ten minutes later, its turn is interrupted, as Stop does. While it's paused, its node holds every
message and event sent to it, from other sessions, plugins, the scheduler, watches and subscriptions, instead of
delivering them:

- The sender hears it was **held** (error code `-32018`), until when, and that it can start a new session if it
  can't wait. The scheduler counts a held fire as held, not failed.
- A newer message with the same **repeat key** replaces an older one: one scheduler entry's fires, one watch's, one
  channel and subject's events. Messages from sessions are all kept. A session keeps at most 50; past that the oldest
  go, and it's told how many.
- What **you** type into it (the dashboard, the phone, its tab) goes straight in: you're choosing to spend.

When the pool recovers, the session gets a notice to carry on, followed by what was held, oldest first. The notice
says why it carries on: usage is back, someone unpaused it with `fleetlayer session unpause` while usage is still
low, or its tier was taken away. Each held
message stays on the node's disk until it's handed over, so a node that restarts mid-release picks up where it left
off and delivers none twice, and a message sent meanwhile goes in after the held ones (its sender hears it's held, for
a moment). A session that ended while paused stays ended, and its held messages go with it. Every pause and carry-on
is an event on the `usage` channel (`usage.paused`, `usage.resumed`, subject `<tab>@<node>`), and so is every message
that was held and then dropped, with how many and from whom (`usage.dropped`: the session ended, more came than it
keeps, or one couldn't be handed over when it carried on), and `/v1/fleet` marks each session's
`usageTier` and `pausedForUsage` (`{since, until, why}`). `fleetlayer fleet`, `fleetlayer sessions` and the MCP `fleet`
tool list a paused session as `paused`, with `usageTier` and `paused: {until, why}` (`--status paused` finds them).

Change the thresholds in the control plane's `control.yaml`:

```yaml
usage:
  pause:
    tiers: {1: 30, 2: 15, 3: 5}       # percent of the week left
    harnesses: {codex: {1: 50}}      # a harness's own, in place of tiers
    forecast: [1]                     # tiers that also pause on the forecast
    resume_margin: 5                  # points above the threshold before carrying on
    interrupt_after: 10m              # or off: never cut a turn
    switch: {to: codex, tiers: [1]}   # ask these tiers to switch to Codex instead of pausing (off when absent)
```

The check runs every minute. `/healthz` reports a problem when it hasn't run for 15 minutes while sessions are
paused, since they wouldn't carry on.

## Restarting sessions

A running agent keeps what it loaded when it started. To have a session pick up a change, restart it: its node closes
its agent and resumes it by its session ID in the same tab and folder.

```sh
fleetlayer session restart worker --reason "new MCP server"   # a session on this machine (yours, with no name)
fleetlayer session restart worker --wait                      # wait until it's back, and say how it went
fleetlayer session restart --all --dry-run                    # what a rolling restart of this machine would do
fleetlayer session restart --harness claude --reason "Claude Code upgrade"
```

**What it keeps.** Everything kept by the session ID: its usage tier, project, shares, subscriptions and watches, and
the session that started it, which hears nothing about the restart. While it restarts, the control plane shows it
as `unknown` (with `restarting`) rather than gone, for five minutes at most; plugins on its own machine see the close
and the resume. The arguments in node.yaml's `harnesses:` (`--dangerously-skip-permissions`
and the rest) apply as at every resume. Claude Code and Codex sessions can be restarted.

**When.** It waits for a safe moment: never while someone's text is in its input line or a prompt, menu or dialog
shows, and a working session only once its turn ends (`--now` cuts the turn). After the resume, a session that was
working, or had background work running, is told in one line that it was restarted, why (`--reason`), and which
background tasks stopped (shells, Monitors and agents don't survive their process), and to carry on. A session that
was idle with nothing running is told nothing, and opens idle.

**Another machine's.** `fleetlayer session restart worker@server` restarts a session on another node through the
control plane, decided as `close` on it (asked by default, like a close). `--on server` rolls through that node's
sessions (a pattern or a list too: `--on 'agents-*'` takes every role node named so, `--on laptop,server` both), and
`--fleet` through every node's, each restarted where it runs; a node on an older Fleetlayer refuses
with what to do.

**When one is needed.** A session says so when it should be restarted to pick up a change: a newer Claude Code is
installed than the one it runs, or the node was updated and Fleetlayer's MCP tools changed since it started (a
session keeps the tools it listed at start). `fleetlayer sessions --json` shows why in each session's
`meta.restartNeeded`; the dashboard marks it "Restart needed" and names the reasons beside Restart, and the phone's
menu says "Restart (update waiting)". `fleetlayer session restart --needed` rolls through just those (with `--fleet`
or `--on`, everywhere). The installed Claude Code is read from where `claude` on the node's PATH leads (the native
installer's `versions/` folder, or npm's package), without running it; anything else isn't known and flags nothing.

**From the dashboard or your phone.** A running Claude Code or Codex session's page on the dashboard has Restart in
its Details (tick "Now, even mid-turn" to cut its turn short), and the phone app has Restart in its menu. Both ask the
control plane's `POST /v1/sessions/restart` `{to, reason?, now?}` as you, decided as your `close` on the session, and
show what happened: restarted, restarting when its turn ends, or not restarted and why.

**A whole node from the dashboard or your phone.** On the dashboard's Machines tab (under Fleet), a linked node with Claude Code or
Codex sessions has "Restart sessions…" under its row: "Restart all N", or "Restart the N that need it" when some say
they need a restart. On the phone, with sessions grouped by node, a long press on a node's heading offers the same,
and asks before it starts. The control plane restarts them one at a time as you (`POST /v1/nodes/restart` `{node,
needed?, reason?}`), each decided as your `close` on it, so a session you may not close is passed over; the next
starts once the last is back in its tab. A working one waits up to 10 minutes for its turn to end and is passed over
if it doesn't; the first failure stops it. The node's row and heading say how far it has got ("Restarting 2 of 5:
api") while it runs, and how it went for ten minutes after. To stop it, press **Stop** beside the progress on the
dashboard, or long-press the heading on the phone and choose "Stop restarting": the session being restarted finishes
coming back, and no other starts ("Stopped after 2 of 5"). Only you, who started it, see Stop; an admin can stop anyone's
with `DELETE /v1/nodes/restart?node=<node>`. It runs in the control plane: one restarted mid-roll leaves the sessions
already done as they are and doesn't carry on.

**Rolling.** `--all`, `--harness`, `--project` or `--tab` (`*` matches any run of characters) restart this node's
sessions one at a time, each waited on until it's back (with `--on` or `--fleet`, until the fleet shows it back).
`--parallel 4` restarts four at once, starting the next as each comes back. A role is a node of its own, so restarting
a role's sessions is `--on <its node>` (a pattern for several: `--on 'agents-*'`).
On another node a working session is skipped unless `--now`. Sessions with someone's text in the input line or a prompt
showing are skipped and listed at the end. A working session is waited on for `--idle-wait` (10 minutes) and then
skipped. The session running the command goes last, since its restart ends the command. The first failure stops the
roll, and it prints `--started-before <time>`: run it again with that to carry on, skipping the sessions already
restarted.

**What needs a restart** (Claude Code, December 2026):

| Change | Restart? |
| --- | --- |
| A Claude Code upgrade | Yes: a running session keeps its version. |
| A new or changed MCP server | Yes. |
| A plugin installed, enabled or updated | `/reload-plugins` in the session, or a restart. |
| A new or changed skill | No: skills folders are watched (`/reload-skills` if one doesn't show). |
| Hooks and most settings in `settings.json` | No: settings files are watched. A few keys are read only at start. |
| `CLAUDE.md`, `AGENTS.md` | Read at start and again after a compaction: restart to apply an edit at once. |
| Codex's config or `AGENTS.md` | Yes: Codex reads them when it starts. |

## Switching a session to another agent

When Claude runs low and your OpenAI plan has room, a session can hand its work to Codex in its own tab and folder:

```sh
fleetlayer session switch --harness codex --note-file note.md   # the session you're in
fleetlayer session switch worker --harness codex --note "…"      # another session on this machine
```

The session writes its handoff note first (where things stand, what's next, anything to watch out for). The switch
waits until it's idle, so a turn is never cut mid-change; a session switching itself ends its turn and the switch
follows. Then its node closes it and starts the new agent in the same tab and folder, with the note and how to read
the old transcript. The fleet links the two as a handoff, and the new session keeps the old one's usage tier and the
session that started it (which still hears when the work is done). Watches and subscriptions name the tab, so they
carry on. If the new agent doesn't start, the old session is resumed by its ID with a line saying why ("The switch to Codex
failed: it didn't start (…). You're back in this session. Carry on with your work."), so the work is never left with no session. The same happens when it starts but its first
turn ends with its harness turning the model down (Claude Code takes any model name and refuses it only then): the new
session is closed and the old one resumed with that reason. Codex instead runs its default model when it doesn't know the one named. A switch
to Codex with such a model still works, and Fleetlayer tells the new session which model is running. When the answer doesn't say (the start took
longer than the fleet waits, or the link dropped), the node waits until no start of the tab can still come (about three
minutes, longer while a start there runs), and resumes the old session only if no new one runs in the tab, so the tab
doesn't end up with both. A switch survives its node restarting: the node finishes it once its session manager has
listed the sessions again. One that can't find or resume any session keeps trying every five minutes and shows as a
problem of its node meanwhile. `--harness claude` switches back.

**Instead of pausing.** With `usage.pause.switch: {to: codex, tiers: [1]}` in `control.yaml`, a tier-1 session whose
threshold is crossed is asked to switch rather than pause, when Codex's own accounts (`codex.usage`) have at least that
tier's threshold left: it gets a notice to write its note and run `fleetlayer session switch`, and is paused as usual if
it hasn't switched within ten minutes. It's off unless you set it, since it spends the other provider's allowance, and
nothing switches back on its own after Claude's reset. `usage.switch_asked` and `usage.switched` events on the `usage`
channel record each ask and switch.

## When every account is spent

A Claude Code session that reaches its account's limit stops on Claude Code's usage-limit menu, and the node moves it
to an account with room ([Claude accounts](guides/ai-accounts.md)). When no account has room, the session waits on the
menu. The node tries it again every five minutes, so it carries on within minutes of the first account's reset.

Nobody has to answer that menu, so it isn't a Needs you item and it sends no phone notification. Overview and Sessions
in the dashboard, and the top of Sessions in the phone app, show one line instead, for as long as sessions wait: "Claude usage is back at 12:00, in 9 hours. 3 sessions are waiting
for it." The time is the soonest that any account the hub reads has room by the rotator's own marks (the week under
98% and five hours under 90%), in your own time zone. The overflow account counts like any other, since it's an
ordinary account until its own limit. The waiting sessions show "Out of usage" where they're listed, and the phone marks them with a grey pause, not
the amber hand of Needs you. When the overflow
account's daily cap has closed it, the cap's Needs you item also says how many sessions are waiting for it.

Claude Code's own "continue automatically at" time on that menu knows only the session's own account, so Fleetlayer
leaves it alone.

Agents see the same. `fleetlayer fleet`, `fleetlayer sessions` and the MCP `fleet` tool list such a session as
`limited`, not `blocked` (`--status limited` finds them). A message to it is refused with "stopped at its usage
limit", and `--queue` leaves it for when the session carries on. A session that started it with `--notify blocked`
isn't told: there's nothing to answer.

## An overflow account

One Claude account can be the **overflow account**: the one with Claude's extra usage turned on. It's used like any
other account while its own subscription has room. Once every account is spent, the sessions you chose carry on on it,
paid with extra usage, up to the monthly limit you set on claude.ai. Turn extra usage on for the
account there first, then choose it on the AI auth hub's page (its menu, "Use as overflow…"). Only one account is the
overflow account at a time, and only you set it: it spends money.

No session spends extra usage until you choose which may. Choose one at a time:

```sh
fleetlayer session overflow review@laptop on    # may carry on on the overflow account once the rest are spent
fleetlayer session overflow review@laptop off   # back to waiting for a reset
```

Or tick them on Needs you. Once every account is spent and sessions you haven't chosen are waiting, Needs you (on the
dashboard and the phone) shows the organisation's admins one item: when usage is back, whose extra usage would pay and
how much of its monthly limit is left, and the waiting sessions, each with a tick. A tick chooses that session at once,
as `on` does, and unticking it is `off`. Past five sessions, the item lists them a machine to a line (ticking a machine
ticks every session on it). On the dashboard, Show all opens each machine's sessions under it. Only a person ticks there: an agent still asks with
`fleetlayer session overflow`. Your phone hears of it once when it first comes up (`usage.overflow_choose`). It goes
by itself when no session you haven't chosen is waiting, or when the account can't pay (extra usage off, its monthly
limit reached, or the daily cap closed it). With `sessions: all` there's nothing to choose, so it never comes up.

An agent can run `on` for any session, its own included, but it's `spend` on that session, so you're asked each time
(Approvals, your phone), whatever your own `ask:` rules say about other things. A role window you open skips the
asking for that role, this included. `off` is a session's own to give up, and another's needs `close` on it. To let every session
use it, set it for the whole fleet in the control plane's `control.yaml`:

```yaml
usage:
  overflow:
    sessions: all     # or none, the default: only the sessions chosen one by one
```

- **Sessions it isn't open to are paused.** Claude Code spends extra usage without asking: once the account is past its
  own limit, no usage-limit menu comes up. So when a session is on the overflow account past that limit, the account
  isn't open to it (nobody chose it, or the daily cap has closed the account), and no other account has room to move it
  to, the control plane pauses it the way it pauses a tiered session (Pausing, above). The session is told to stop, its
  turn is interrupted, and its machine holds its messages. It carries on once another account has room, the account
  opens to it, or the account resets. Only the hub's readings and the session's own machine's count, so nothing another
  machine sends keeps a session running. The event is `usage.overflow_parked`.
- **One decision for the fleet.** The hub, which polls every account, releases the overflow account once every other
  account is spent by the account rotator's own marks (98% of the week, or 90% of a 5-hour window), and holds it back
  again once any of them is 3 points clear of those (a reset). It publishes that as `claude.overflow`, and every
  machine's rotator coordinator applies it. Until then the account's own subscription counts like any other's: sessions
  move to it, stay on it and switch to it by hand while it has room. Released, it opens past its own limit only to the
  sessions you chose: each machine hears its own choice from the control plane (`claude.overflow_sessions`, which no
  node can publish), and its coordinator tells each chosen session's rotator that the account has room whatever its
  own week says, since extra usage pays. To every other session it's a spent account. A chosen session goes to it only
  when no other account has room.
- **The pool leaves it out.** The share of the week left (the Usage page, the forecast, pausing) counts only the
  subscriptions. Optional sessions pause at their thresholds as before, unless you chose them for the overflow account:
  those keep running on it while it's in use.
- **What it costs.** The hub reads the account's extra usage from Claude with each poll (`extraUsage` in its
  `claude.usage` readings, as Claude answers it: amounts in the currency's smallest unit). The trend's `overflow` has
  what was spent this month and the monthly limit, dollars an hour now and over the last day (from the rises in what
  was spent), `toNextReset` at the day's rate (or, before it's been used, the pool's API-equivalent rate), and `ready`:
  whether it can spend at all. The Usage page shows them, and warns when it can't take over (extra usage off, out of
  credits, or the monthly limit reached), since then it's no backstop.
- **Events:** `usage.overflow` when sessions start spending on it (with the day's dollars an hour), which also reaches
  your phone. `usage.overflow_ended` when it's held back again, and `usage.overflow_limit` once a month when it has used
  80% of its monthly limit. `usage.overflow_choose` when sessions you haven't chosen are waiting that it could pay for,
  once each time, which reaches the admins' phones.

### A daily cap

A daily cap is the most the overflow account may spend in any 24 hours, in its currency. It always applies, day and
night. An admin sets it on the Usage page ("Change cap" on the overflow account's card), or from the command line:

```sh
fleetlayer usage cap          # the cap, and what the account spent in the last 24 hours
fleetlayer usage cap 250      # $250 per 24 hours
fleetlayer usage cap off      # no cap
```

You can also start from a cap in the control plane's `control.yaml`:

```yaml
usage:
  overflow:
    daily_cap: 250    # per 24 hours; none by default
```

Once someone sets the cap on the Usage page, the API or the command line, that value wins over `daily_cap`, and
editing `daily_cap` changes nothing. `fleetlayer usage cap` and the Usage page show where the cap came from. Turning
the cap off there is kept as off too.

Changing the cap through the API (`POST /v1/usage/overflow-cap` with `{"amount": 250}`, or `null` for no cap) is for the
organisation's admins. Raising it or turning it off from a browser needs your passkey from the last ten minutes;
lowering it doesn't. An agent can read the cap and lower it with `fleetlayer usage cap`. Raising it or turning it off
is `spend` on `overflow-cap:<amount>` (or `overflow-cap:off`), so you're asked in Needs you. That holds even under
`default: allow`, unless an allow rule names `overflow-cap` itself. Untrusted agents can't change the cap at all.
Every change is in the audit log, and your phone hears of it.

What counts is the rise in what the account spent, from its own hub's readings, over the last 24 hours. When the
monthly figure drops (a new month), the next reading counts in full. Once the cap is reached, the overflow account
closes: its subscription still works like any other account's, but no session carries on with it past its own limit,
and Needs you asks whether to carry on (your phone too). Approve, and the sessions you chose
may spend another cap's worth. Spending past that closes it again with a new question. Deny, or leave it, and they
wait. It opens again by itself once the last 24 hours' spending falls under the cap, or when you raise the cap, and
anything you allowed ends then.

If the account is in use but its spending hasn't been read for 30 minutes, it closes too, since Fleetlayer can't tell
what it's spending. It opens again with the next reading. The control plane checks this every five minutes, whether
readings arrive or not, and `/healthz` reports it degraded if those checks stop. Your phone hears of that as well.

Only the machine that runs the AI auth hub says which account is the overflow account. If a second machine sends that
reading, Fleetlayer can't tell whose figures to count, so the account closes until only one machine has sent it for
24 hours, and your phone hears which machines did.

The cap is per overflow account. Only Claude has one today.

Its events are `usage.overflow_capped`, `usage.overflow_carry_on`, `usage.overflow_uncapped`,
`usage.overflow_unread` and `usage.overflow_cap_set`.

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
- **The pool's pace counts across resets.** A pool's rates add up its accounts' use over the window, in every stretch:
  what was used before a reset still counts, and the first figure after it is what's been used since. Only a plan
  change starts afresh, since its figures measure another allowance. Without this, an account that had just reset
  added nothing to the pace, and the forecast jumped days later.
- **The outlook** goes by the pool's pace over the last 3 days. Replaying 10 days of a fleet's history at 55 moments
  before the pool really ran dry, that pace named the run-out with a median error of about 9 hours; the last day's
  pace missed by 18, and the last two hours' by 19. The control plane chooses it, so the dashboard, the phone apps and
  the warning all say the same thing. With less than 3 days of history, the outlook names the span it has: "the last
  5 hours' pace", "the last 2 days' pace".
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
   "pacePerHour": 2.6, "basis": "the last 3 days' pace",
   "outlook": {"dryAt": "…", "backAt": "…", "gapHours": 19, "apiCost": 216.6},
   "tokensPerHour": 6300000, "avgTokensPerHour": 5100000, "costPerHour": 31.2, "avgCostPerHour": 26.0,
   "apiCostToNextReset": 1092.0,
   "roomAt": "…", "roomAccount": "team@example.com",
   "series": [{"at": "…", "left": 70, "accounts": 5, "rate": 3.0, "avg": 2.1, "tokens": 6000000,
               "tokensAvg": 5000000, "cost": 30.1}]}}}
```

- Rates are points of the window an hour. A rate is `null` until there's enough of the stretch to tell.
- `runsOutAt` uses the rate now, or the average without one; `beforeReset` says whether that's before `resetsAt`.
  `binding` names the window that runs out first before its reset (`sevenDay`, `fiveHour`, `model:<name>`), if any.
- A window whose reset has passed shows `pct` 0 and its next reset until a new reading comes.
- `outlook` is the pool's forecast at `pacePerHour`, which `basis` names in words, from the hours or days of
  history it counts (at most 3 days): `null` when it lasts eight days. Its `apiCost` is the API cost of the gap at the last 3 days' dollars an hour.
- Tokens are an hour's worth (two hours for the rate now, a day for the average); dollars likewise.
  `apiCostToNextReset` is the day's average cost an hour until the pool's next reset.
- `roomAt` is when the first account the hub read in the last 20 minutes has room by the rotator's marks (the week
  under 98%, five hours under 90%), and `roomAccount` is that account. It's now when one has room already, and missing
  when no such account says when it resets. Overview and Sessions show it while sessions wait at their usage limit.
- Each series has at most about 300 points.
