# The ai-auth plugin

`ai-auth` lets every agent you run, on every machine, use your own Claude accounts, and shows each
account's usage everywhere, while the sign-ins stay on a machine you control. The control plane never holds them;
it only relays them encrypted end to end to each node's key
([protocol section 8](../protocol.md#8-sync-and-sealed-secrets)).

## Two halves, one binary

- **The hub** runs once per person, on an always-on machine they control (a home server VM, a Mac mini, a VPS), never
  on the laptop they close and carry: the agents on servers depend on it. It holds each
  account's normal sign-in, used only to poll usage and identity, and its setup token (`claude setup-token`: lasts a
  year, inference only). It signs in and refreshes by running Claude Code's own binary, never by calling Anthropic's
  OAuth endpoints itself, and serves a small web UI for the sign-ins (showing each machine's key fingerprint there is
  planned; today the hub's node pins each key in `known-keys.json`).
- **On every node** (`sync_target`), it writes the setup tokens into account slots, serves the coordinator API that
  the account rotator reads, and checks that each token works. The rotator is a separate Claude Code plugin that moves
  sessions to another account before one runs out ([AI accounts guide](../guides/ai-accounts.md)).

## Token facts that shape it (tested November 2026)

- A normal sign-in's refresh revokes the old access token at once, so a normal sign-in can't be shared. The hub keeps
  its normal sign-ins in a directory of its own that no session uses; sessions on the hub's machine get setup-token
  slots like every other node.
- A setup token can't read profile or usage (403), so the target learns nothing from it: every bundle item carries
  what the slot and rotator need.

## What a setup token can't do

A setup token has only the `user:inference` scope. Sessions that use one run Claude normally but lose what needs a
full claude.ai sign-in: claude.ai connectors (gone from `claude mcp list`), and very likely artifacts, Remote Control
and cloud sessions, since the profile endpoint refuses the token. That's the default here, and the right choice for a
fleet that runs several accounts across several machines and uses its own replacements (a shared browser over
Fleetlayer, a phone relay for remote control).

For people who need those features, a second mode is planned, not built: the hub as the only thing that ever
refreshes each normal sign-in, sending every node the fresh short-lived access token (full scopes, no refresh token)
after each refresh. Tested so far: a session uses an entry with no refresh token as long as the server accepts it, and
re-reads the slot after a 401. Still to test: whether a refresh revokes the previous access token at once. The cost:
every node depends on the hub around the clock (an access token lasts about 8 hours), and each sign-in is redone
monthly.

## The tokens bundle

`ai-auth/tokens`, secret. Items: one per account,
`{slot, accountUuid, email, expiresAt, token}`, where `expiresAt` is a year after the hub got the token, not after it
was sent. Applying it makes the node's managed slots match: writes each slot, removes managed slots no longer in it,
and replaces a sign-in someone made by hand: the hub manages every slot, and a hand sign-in would expire while a
setup token lasts a year. Account 1 goes into Claude Code's default sign-in (`~/.claude`); `default_slot: false` on a
node leaves that alone.

- **macOS:** the login keychain item `Claude Code-credentials-<first 8 hex of sha256(NFC slot path)>`, account `$USER`,
  written through `security -i` so the token never appears in a process list. This needs the login keychain unlocked,
  so **on macOS the node runs as a per-user LaunchAgent**, never a LaunchDaemon.
  Claude Code 2.1.332 writes its own items the same way (`security -i`, `add-generic-password -U -a <user> -s <item>
  -X <hex>`), so writing with `-U` over an item Claude Code made needs no dialog. Keep `-U`: deleting and adding again
  leaves a moment with no item, and a session reading then takes the account as signed out. Claude Code splits a
  sign-in longer than 4032 characters (the limit of `security -i`'s input) into a second item (`-a`/`-b`) with a
  pointer in the main one; a setup-token entry is far shorter. It also takes `.storage-write.lock` in its config
  directory before writing, which this plugin doesn't, so a write that lands as a session refreshes the same slot
  could be lost (unlikely: setup-token slots never refresh).
- **Linux:** `<slot>/.credentials.json`, mode 0600.
- The entry has no refresh token; Claude Code uses it as it is and leaves it alone.
- **Only the hub's bundle is applied.** Any node can run a plugin of this name and publish a bundle of the same name,
  so the hub signs each tokens bundle with a key of its own (`signing-key` in its folder, or beside its tokens file
  without `hub:`), and a node applies only bundles signed by the key its own config names: `key: ed25519:…` in the
  plugin's `config:`. The hub logs that key at start and publishes it as a `bundle.signing_key` reading, and `fleetlayer
  secrets keys <its key file>` prints it on the hub's machine. A node never trusts a key on first sight, since whoever
  sent first (or a control plane that's been taken over) would decide it for good: without `key:`, a signed bundle is
  refused, and the refusal names the key to configure. A hub on the same machine as its node (`role: both`) trusts its
  own key with nothing to configure. Once trusted, the key is remembered in
  `~/.local/state/fleetlayer/ai-auth/sources.json`, so a node set up before this rule keeps the key it
  pinned. Another key, or an unsigned bundle, is refused and logged. If a node pinned a key that isn't the hub's (set
  up before this rule, or by mistake), the control plane notices from the two readings and says so on the `secrets`
  channel (`secrets.pin_mismatch`, [Events](../events.md#nodes-trusting-the-wrong-bundle-key-secrets)): set that
  node's `key:` to the key the hub prints (a key the config names replaces the pin, and the wrong key is never
  trusted again). The key moves with the hub, so after `fleetlayer
  move hub` its nodes keep taking its bundles with nothing to change. `from:` in a node's config still names the one
  node it takes the bundle from.
- **A new key.** `fleetlayer secrets keys <key file> --rotate` on the hub makes a new key, and keeps a statement
  signed by the old one that hands over to it (no copy of the old private key is kept). Restart the hub's node: for 30
  days every bundle carries that statement, and a node that trusts the old key moves to the new one by itself, refusing
  the old one from then on, whatever its `key:` still says. The statement moves every bundle a node pinned to the old
  key (the tokens and the Codex sign-ins). A node off for longer than 30 days needs `key:` set to the new key.
- **A key that may be stolen.** Whoever holds a copy can sign bundles, and can make a rotation statement of their own
  before you do. Recover with `--revoke`: the new key is vouched for by nothing, so set each node's `key:` to it. A
  node that's told the new key moves to it at once and refuses the old one for good, its bundles and its statements
  alike. A node refuses versions dated more than ten minutes past its own clock, so the most a stolen key can do is
  hold the hub's bundles back that long. A key a node moved away from is never trusted there again: a `key:` still naming it is
  ignored (the node's log says so), and going back to it means removing the node's
  `~/.local/state/fleetlayer/ai-auth/sources.json` by hand.
- **Always signed.** The hub signs every bundle, so a node refuses an unsigned one, with `from:` set or not.
- Each token is also listed in the node's secrets registry as `claude://account/<slot>`, so the node redacts it from
  everything it sends the control plane ([scrubbing](../credentials.md#scrubbing-what-leaves-a-node)).
  `_fleetlayer.dev/sync/forget` (`fleetlayer secrets forget`, a role's window ending) removes every managed slot, as
  an empty bundle would.
- **Replacing a token under a running session works.** A session keeps the token it holds
  in memory while that token works; once it's rejected (401), the session reads the slot again on its retry and
  carries on with the new one, so nobody sees a failure. Still untested: how fast revoking a setup token takes
  effect.

## Readings

- Kind `claude.usage`, keyed by account UUID, each with its own `at` and reset times. Sessions report the five-hour
  and seven-day figures from response headers as they work, setup-token sessions included (seen in Claude Code's
  `rate_limit_event`; not yet confirmed through the rotator's `$.session.usage().rateLimits`); only the hub's polling has the per-model weeks, which go
  stale while the hub sleeps.
- Kind `claude.overflow`, keyed `fleet`, from the hub: `{account, email, released}`, the account chosen as the
  overflow account on its page and whether every other account is spent (`released`), decided from its own polls at
  the rotator's marks ([An overflow account](../usage.md#an-overflow-account)). Every node's coordinator subscribes to
  it and shows the account to rotators with `isOverflow`, as an ordinary account while its own subscription has room.
  Released, it's open past its own limit only to the sessions the person chose: their rotators'
  `GET /state?session=…` shows it with `overflowOpen` (room, whatever its own week reads). The hub's polls also pass on an
  account's extra usage as Claude reports it, as `extraUsage` in its `claude.usage` reading.
- Kind `claude.overflow_sessions`, keyed by node name, from the control plane itself (`control-plane`): `{all,
  sessions: [<session ID>...]}`, which of that node's sessions may use the overflow account (`fleetlayer session
  overflow`, `usage.overflow.sessions`). Each node hears only its own, and no node may publish the kind. While the
  daily cap has closed the overflow account ([A daily cap](../usage.md#a-daily-cap)), it's `{all: false, sessions:
  [], capped: true}` on every node.
- Kind `claude.sessions`, keyed by account UUID: `{sessions: [<Claude session ID>...]}`, the sessions registered
  with this machine's coordinator that are on that account now. Published when the list changes, and for every
  account every five minutes (an account with none gets an empty list). The dashboard's Usage page lists them by
  `tab@node` in each account's row.
- Kind `claude.tokens`, keyed by account UUID: `{since, models: {<model>: {input, output, cacheRead, cacheWrite}}}`,
  the running totals of the tokens this machine's sessions used on that account since `since`. Every five minutes the
  node half reads the new lines of the transcripts of the sessions registered with its coordinator (and their
  subagents'), counts each assistant message once, and adds it to the account the session is on then; it publishes
  the accounts that changed, and all of them every half hour. What it has read is kept in `tokens.json` in the
  rotator's folder, so a restart doesn't count anything twice. The control plane turns them into tokens and dollars an
  hour ([Usage](../usage.md)).
- Kind `claude.token_health`, keyed by account UUID, `data` `{ok, email, claudeVersion, error?, limited?, limit?}`
  (an account out of usage answers with its limit, which proves the token works: `ok: true`, `limited: true` and the
  limit's line, never an error): the node half runs
  `claude -p` from each managed slot (a few seconds, one small request) when the slot is new or its token changed,
  after each Claude Code upgrade, a day after its last check and an hour after a failed one, and straight after a
  bundle is applied. Separate from applying: `applied: true` only says the write worked. The control plane can alert
  on `ok: false` and on a reading that stops coming. When Claude Code itself is missing or won't run (a deleted
  binary, a `~/.local/bin/claude` link into a folder a reboot wiped), that's this machine's problem, not the tokens':
  the plugin's status says `claude not found at <path>` (in `fleetlayer status`), no reading is published and no
  account is marked as not working, and each account is checked once Claude Code is back (it's looked up again every
  four minutes). These runs never update Claude Code (`DISABLE_AUTOUPDATER=1`).
- The node half serves the rotator's coordinator API on its socket (`coordinator.sock` in `~/.claude/account-rotator`,
  `GET /state` long polls, `POST /readings`; the rotator's coordinator API 0.7.1). It runs in **borrow mode**: nothing
  is polled, refreshed or signed in, since setup tokens can't read usage or profiles. Its accounts are the managed
  slots (the rotator's ID is the slot number); add, remove and sign-in answer 409. Its state says `managedBy: "the
  auth hub"`, so the rotator offers no Sign in, Add or Remove. Readings sessions post are published as `claude.usage`
  keyed by account UUID, `data` the coordinator's reading shape `{fiveHour?, sevenDay?, models?, at, source}`;
  readings from elsewhere (the hub's polls, other nodes' sessions) come in by subscription and the newest whole
  reading wins, keeping model weeks. A token a session saw rejected, or a failed `token_health` check, shows the
  account as not working until a response or a passing check says otherwise; an account that leaves the bundle goes
  once its sessions have moved off. The version starts at the clock in milliseconds. A rotator's own coordinator
  holding `coordinator.lock` is asked to shut down, and a `claude.coordinator` reading says who holds it.
- The node half chooses the account each Claude session starts on (its `accounts` role,
  `_fleetlayer.dev/harness/account`): of the accounts whose token works, that aren't being removed and aren't spent
  (5-hour window at 90%, week at 98%), the one with the least of its week used, counting each model's own week; one with no reading yet only after every one with a reading.
  The answer is `CLAUDE_SECURESTORAGE_CONFIG_DIR` set to its slot (empty for Claude Code's own sign-in), and nothing
  else: the session's config, transcripts and settings stay in `~/.claude`, so it resumes on any account. Asked with
  `limited: true` (the session shows the usage-limit menu), it first counts the session's account spent, as the
  rotator's `POST /accounts/:id/spent` does, by the rotator's registration of that session, and names another. With
  `limitShownAt` (when the menu first showed), a menu from before the account's limit reset is stale. That's when a
  reading taken since has room and the window that limits the account started after the menu showed. Then the account
  isn't counted spent, and the answer is the same account (`same: true`) while it has room. With `limitResetsAt` (when
  the menu says its limit resets), the menu's own reset time decides instead. A time that has passed makes the menu
  stale. When the time is within an hour of one of the account's windows' reset times, the menu is the account's, and
  the account counts spent. When it matches none of them and a fresh reading has room, another account drew the menu
  (the session was moved since it showed). The session's account isn't counted spent then. The session moves to the
  account with the most room, which may be its own, and never to the account whose window resets then. Past its own
  limit, the overflow account has room only for the sessions it's open to.
- It needs the rotator 0.10.2 or later, the first that knows this coordinator by its name (`GET /hello` answers
  `fleetlayer-ai-auth`) and leaves it alone; from 0.7.7 the rotator also hides Sign in, Add and Remove.
- The hub polls each signed-in account's usage every five minutes and publishes it as `claude.usage` with
  `source: poll`. When an access token has expired it has Claude Code refresh it first (`claude -p /usage` from that
  sign-in), which revokes the old one: nothing but the hub may read its sign-ins.
- Kind `claude.signin_age`, keyed by account UUID, `data` `{email, daysLeft, warn, number, signedIn, signInNeeded,
  tier}`: `number` is the account's number on every machine, `signedIn` whether the hub holds a normal sign-in for it,
  `signInNeeded` why the last poll found it needs signing in again (null when it doesn't), and `tier` the
  organisation's rate-limit tier from the profile (`default_claude_max_20x`). One per account the hub manages, so it
  doubles as the fleet's account list (`fleetlayer-claude-accounts`, below). A normal sign-in's refresh token expires
  about 30 days after the sign-in, on a fixed date that refreshing doesn't move, and the usage endpoint doesn't say
  when. The hub takes the date from the stored credential when it's there, else counts 30 days from the sign-in, and
  sets `warn` from day 25, so an agent can ask the person to sign in again before polling stops.
- Kind `claude.setup_token_age`, the same shape: setup tokens last a year from when they were made; `warn` a month
  ahead.

## The hub

One process: the plugin with `role: hub` and a `hub:` section, under a Unix user of its own on an always-on machine.

```yaml
plugins:
  - name: ai-auth
    command: fleetlayer-ai-auth
    grants: [sync.publish, reading.publish, reading.subscribe]   # subscribe: the machines' Codex readings
    config:
      role: hub
      targets: [laptop, server]                      # the nodes that get the tokens
      hub:
        dir: ~/.local/state/fleetlayer/ai-auth-hub     # default; made 0700
        listen: 10.0.0.5:7660                         # behind a private HTTPS proxy, never the internet
        login_file: /etc/aiauthhub/login              # at least 32 random characters, 0600; leave out to use only signin
        signin:                                       # optional: "Sign in with Fleetlayer" (docs/plugins/signin.md)
          issuer: https://signin.example
          secret_file: /etc/aiauthhub/signin-secret   # the same secret as the hub's client in the sign-in settings
          base_url: https://hub.example               # register <it>/_/auth/callback, <it>/_/signed-out, and
                                                      # backchannel_logout_uri <it>/_/auth/backchannel-logout
        trusted_proxies: [10.0.0.2]                   # whose X-Forwarded-For is believed
        login_hint: "1Password: infra/ai-auth-hub-login" # optional, shown under the login box; never the key
        heartbeat:                                    # optional, Gatus external-endpoint style
          url: https://status.example/api/v1/endpoints/ai-auth-hub/external
          token_file: /etc/aiauthhub/heartbeat-token
```

The settings refuse unknown keys. Besides the ones above:

| Setting | Default | What it is |
|---|---|---|
| `role` | `node` | `node`, `hub` or `both` (a hub that also writes the tokens on its own machine) |
| `default_slot` | `true` | Write account 1 into `~/.claude`; `false` leaves that sign-in alone |
| `slot_dir` | `~/.claude/accounts/{slot}` | Where account 2 and up go, the rotator's slots |
| `claude` | `claude` on the `PATH`, then the usual install places | Node: the Claude Code binary for the token checks |
| `from` | the first node that sent a bundle, remembered | Node: the hub's node, the only one whose tokens it applies |
| `codex` | `false` | Node: let the hub sign this machine's Codex in ([Codex sign-ins](#codex-sign-ins)) |
| `codex_accounts` | none | Hub: which Codex accounts each target may have, by node (`server: [1, 2]`); a target not named gets none |
| `codex_account` | `1` | Node: the hub's Codex account this machine uses |
| `codex_bin` | `codex` on the `PATH`, then the usual install places | Node, and a hub with ChatGPT sign-ins: the Codex binary |
| `tokens_file` | `tokens.json` in `hub.dir` | Hub: the tokens bundle it publishes |
| `hub.service` | `ai-auth-hub` | The name it gives the node's gateway (`ai-auth-hub.localhost`) |
| `hub.address` | `hub.signin.base_url` | Where people open the hub when your own proxy routes it, not a Fleetlayer gateway (`https://hub.example.com`): the dashboard's Services page links it |
| `hub.signin.client` | `hub` | The hub's client ID at the sign-in service |

- **Opening the hub:** with `signin`, the login page offers "Sign in with Fleetlayer". Who may open it is the
  policy's `sign_in` on `service:hub`, which the sign-in service checks before it sends anyone back; by default a
  tenant's admins have it and nobody else does. The login key keeps working beside it until the deployment leaves
  out `login_file`. Signing out of the hub signs out of Fleetlayer too, and signing out at Fleetlayer (from another
  service, or everywhere) ends the hub's session, once the hub's client has a `backchannel_logout_uri`.
- **The person does every sign-in from their own browser**, in the hub's page: it shows Claude Code's sign-in link,
  they sign in as that account, and paste the code the page shows back into the hub. Each account needs a normal
  sign-in (for usage, monthly) and a setup token (for the agents, yearly). The hub's account numbers are the account
  numbers on every machine: account 1 is each machine's default sign-in (`~/.claude`), 2 and up the rotator's slots. A
  new account takes the lowest free number. **Delete** signs the account's normal sign-in out, removes it, and every
  machine clears that slot on the next publish (a setup token itself can only be revoked on claude.ai). Claude Code's
  own messages (a code cut short, a code refused) appear on the page.
- **The page** lists the accounts with each one's sign-in, setup token and usage at a glance, and offers the one
  action an account needs next (Set up, Sign in, Make token). Each flow runs in a dialog: open the sign-in link, paste
  the code, checking, done; it closes by itself and the account updates in place. "Set up" runs the sign-in and the
  setup token back to back. Cancel stops the flow on the hub (its `claude` is killed). Starting a flow for an account
  stops the one already running for it; a reloaded page offers to continue a flow still running. Its files
  (`plugins/ai-auth/web/`) are built into the binary: no CDN, no inline script. Every answer carries a
  strict Content-Security-Policy, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer` (so the sign-in page never
  learns the hub's address) and `Cache-Control: no-store`; sign-in links, codes and tokens are never stored in the
  browser.
- **A setup token must be the account's own.** It belongs to whichever claude.ai account the person's browser was
  signed in as, and nothing in the token says which. The hub keeps the organization from the account's profile at
  sign-in, and after the usual check makes one tiny request with the new token for its `anthropic-organization-id`
  header. A token for another organization is refused ("That token is for a different Claude account…"). A token
  whose organization couldn't be read is kept but shown as "Account not checked", and the poll tries again (it also
  reads the organization of accounts signed in before the hub kept it, from their stored sign-in). Only two known,
  different organizations count as a mismatch: such a token is left out of the bundle, shown as "Wrong account", and
  fails the heartbeat. An unknown side never drops a token.
- **The JSON API** (every route behind the login): `GET /api/state` (accounts with `tier`, `signInExpiresAt`,
  `tokenExpiresAt`, `tokenWrongAccount`, `tokenUnchecked`, the last poll's `usage` and `signInNeeded`, and the running
  `flows`), `POST /api/accounts`, `DELETE
  /api/accounts/{n}`, `POST /api/accounts/{n}/sign-in` and `/setup-token` (answer a flow `id`), `GET /api/flows/{id}`
  (`stage`: `starting`, `link`, `checking`, `done`, `failed` or `cancelled`; `url`; `message`, Claude Code's words
  about the latest code), `POST /api/flows/{id}/code` and `DELETE /api/flows/{id}` (cancel).
- **Its folder** holds `hub.json` (accounts and dates), `tokens.json` (the bundle, 0600, published whenever it changes)
  and `home/.claude/accounts/<n>` (the normal sign-ins). Losing it costs a few minutes of signing in again; the tokens
  already on the nodes keep working for up to a year, so leaving it out of backups is the safer choice.
- **Its login** is one long random value compared in constant time. Five failures in 15 minutes lock that client
  address out for 15 minutes (behind a proxy, set `trusted_proxies` so one person's typos don't lock everyone out).
  Sessions are an HttpOnly, Secure, SameSite=Strict cookie lasting 12 hours, kept in memory: a restart signs everyone
  out.
- **Monitoring:** `GET /healthz` answers 200 while the hub can read its folder, for an uptime check. The heartbeat is
  pushed after every five-minute round, `success=false` with the reasons when an account couldn't be polled or
  refreshed, so a hub that's up but no longer working alerts too.
- **What it protects against:** run it as a system service with its own user and hardening, and the agent users on
  the same machine can't read its sign-ins. Whoever administers the machine as root still can: that holds for anything
  on a host someone else manages.
- **Trying the page out:** `fleetlayer-ai-auth demo [--listen 127.0.0.1:7697]` serves the hub's page with made-up
  Claude and Codex accounts on a clock pinned to 1 December 2026, from a throwaway folder: nothing is signed in and
  nothing is sent anywhere. A browser with the cookie `hub_session=demo-session` is past the login. It's what the
  screenshots on fleetlayer.ai/screenshots are taken from (`scripts/screenshots/hub.mjs`).

## Codex sign-ins

The hub keeps Codex sign-ins beside the Claude accounts, numbered on their own, and sends them encrypted end to end
the same way, in a second signed bundle, `ai-auth/codex`: one per target, holding only the account that machine uses,
and nothing for a machine that didn't opt in, so no machine holds another's credential. The hub decides which accounts
each target may have (`codex_accounts:` in its config, by node: `server: [1, 2]`); a target not named there gets no
Codex sign-in at all, so a machine that's a target only for Claude tokens can't take one by opting in. A machine asking
for an account it isn't allowed gets none, and the page lists it as "opted in, but the hub doesn't allow it". A target
gets none until its `codex.account` reading has said whether it opted in and which account it wants. A target that
leaves the hub's targets is sent an empty bundle, every half hour until it has applied it, so the hub's sign-in comes
off it (the hub remembers which targets it sent one, in `codex-targets.json`); a target refused by access control is
tried again an hour later, not every round, and a leaving target refused for a day is given up on, said in the hub's
heartbeat for a week (sign it out there by hand). A target dropped before this hub kept `codex-targets.json` isn't
sent the empty bundle: run `codex logout` on it. The Codex sign-in is judged from `auth.json` only when Codex keeps
sign-ins there (its default, `file`); with `keyring` or `auto` it can't be told. Three kinds of account can go to
many machines at once:

- **A ChatGPT sign-in** (Plus or Pro), which runs on your ChatGPT plan. The hub signs in itself, and only the hub
  ever refreshes it (below).
- **An OpenAI API key** (`sk-…`, from platform.openai.com), billed per token. It doesn't expire.
- **A Codex access token**, for ChatGPT Business and Enterprise workspaces, made at chatgpt.com/admin/access-tokens
  with the number of days it lasts. Runs act as the person who made it.

A ChatGPT sign-in's refresh token works once, so if two machines held it, whichever refreshed first would sign the
other out. So the refresh token never leaves the hub. The hub signs in through Codex's own app-server, in a folder of
its own (`codex-chatgpt/<name>` in its state, with Codex set to keep the sign-in in a file there). The page shows
OpenAI's address and a one-time code: you open the address, sign in with the ChatGPT account the machines should
use, and enter the code. The machines get only the access token, which lasts about ten days, with no refresh token.
Codex runs on that and never tries to refresh it (checked on Codex 0.172 and 0.177, through `codex exec` and the
app-server). The hub renews the sign-in through Codex once its token has fewer than seven days left, and sooner
when a machine's check fails with it, at most once an hour. The machines get the new token with their next bundle.
Renewing doesn't cancel the tokens handed out before, so nothing stops while the new one travels. A sign-in the hub
couldn't renew fails its heartbeat once its token has fewer than five days left.

Every ten minutes the hub also reads each ChatGPT sign-in's usage through Codex and publishes it as a `codex.usage`
reading with source `poll`, as it does for Claude's accounts. The Usage page then shows Codex's 5-hour and weekly
windows even when no Codex session runs anywhere. The read holds the sign-in as a renewal does. If Codex renews the
token while answering, the hub keeps the new one, and the machines get it with their next bundle.

- **On the hub's page**, "Add Codex account" takes the kind and an optional name for it. A ChatGPT sign-in then
  shows the code to enter at OpenAI, and the account appears once you've signed in (within 15 minutes), named after
  its email unless you gave a name. An API key or token is pasted instead (checked: an API key starts `sk-`, a token
  doesn't), and for a token you give the days it was made for. The page shows each account by its last four
  characters (a ChatGPT sign-in by its plan), when it expires (warning from 14 days ahead; for a ChatGPT sign-in,
  only a renewal that failed), and the machines signed in with it, from their `codex.account` readings. The machines
  that haven't opted in are listed too. Delete takes it out of the bundle, and every machine signed in with it signs
  out. Revoke a key or token yourself where you made it. A ChatGPT sign-in is signed out at OpenAI by the hub
  (`codex logout` in its folder), which ends the tokens the machines held too.
- **On each node, only with `codex: true`** in its ai-auth config, so a hub never takes over a machine's
  own Codex sign-in unless the machine says so. Without it, a delivered bundle isn't looked at, no source is pinned
  for it, and it's answered as applied (nothing to do), so the hub's node doesn't keep sending it. With it, the bundle
  is taken only when signed by the key the node already trusts for the tokens bundle; it's never pinned on first sight
  on its own, so a node that hasn't had the hub's tokens yet takes none. With `from:` (the tokens trusted by node),
  it's taken from that node only, and its key is pinned on first sight from it. `codex_account: <n>` picks the hub's account (default 1), and
  `codex_bin` the Codex binary (default: `codex` on PATH, then `~/.local/bin`, `/opt/homebrew/bin`,
  `/usr/local/bin`). The node signs in through Codex's own command (`codex login --with-api-key` or
  `--with-access-token`, the secret on stdin, never in a process list), so it lands wherever Codex keeps it (its
  `auth.json` or the keyring). Codex has no such command for a ChatGPT sign-in, so the node writes `auth.json`
  itself (0600, with an empty refresh token). That needs Codex to keep its sign-in in that file, its default; with
  `cli_auth_credentials_store` set to `keyring` or `auto`, the node refuses and says so. The node remembers what it signed in with in `codex-managed.json` beside its other state
  (a digest of the secret, never the secret). The same credential again changes nothing. When the account leaves
  the bundle, the node's secrets window ends (`sync/forget`), or `codex: true` is turned off, it signs out with
  `codex logout`, but only while Codex is still signed in with what the hub gave it: the hub's credential (by its
  digest) in the field `auth.json`'s `auth_mode` says Codex uses (`OPENAI_API_KEY` for an API key, the access token
  for a ChatGPT sign-in). A ChatGPT sign-in is signed out by removing `auth.json`, never with `codex logout`: that
  revokes the access token, which every machine shares. Another API key or ChatGPT sign-in, or no sign-in at all, is
  the person's: left alone, and the hub's claim dropped. When it can't be
  told (Codex set to keep sign-ins in the keyring, where a left-over `auth.json` says nothing), nothing is signed out
  and the claim stays, with `undecided` in the `codex.account` reading saying so; sign out by hand. The credential is
  listed in the node's secrets registry as `codex://account/<n>`, so it's redacted, for as long as the claim lasts;
  while a new one signs in, both are, and a refused new one leaves only the live one.
- **Codex's daemon reads its sign-in only when it starts**, so after a new sign-in the node touches
  `~/.local/state/fleetlayer/codex-signin-changed`, and Codex's harness plugin restarts the daemon: at once when no
  thread is working or waiting on the person, else once none is, with "its daemon restarts once no thread is working"
  in its status meanwhile. An open Codex TUI shows "Reconnecting to server…" and carries on. A renewed token for the
  same ChatGPT sign-in needs no restart: the daemon keeps using the token it has, which still works, and reads
  `auth.json` again if OpenAI ever refuses it. A sign-in through the
  daemon itself (`account/login/start`) would take effect without a restart, but would hand the secret to a second
  process.
- **Readings** (never a secret): `codex.account`, keyed by node, `{optedIn, account, managed, number, credential,
  last4, expiresAt, undecided, status}` (`account` is the number it asks for) (`status` is `codex login status`'s first line), after each bundle and every half hour; and
  `codex.token_health`, keyed by node, `{ok, error?, number, credential, codexVersion}`, from one tiny `codex exec`
  in a fresh private folder when the sign-in is new, then daily, and hourly after a failure. The hub subscribes to both
  and takes them only from its targets; an expired account, a ChatGPT sign-in it couldn't renew in time, or a
  machine it signed in whose check from the last three days fails, fails its heartbeat (a machine's text cut to one line of 200 characters).

```yaml
plugins:
  - name: ai-auth
    command: fleetlayer-ai-auth
    config:
      codex: true          # let the hub sign this machine's Codex in
      codex_account: 2     # the hub's Codex account 2 (default 1)
```

And on the hub, which accounts each machine may have:

```yaml
    config:
      role: hub
      targets: [laptop, server]
      codex_accounts:
        server: [1, 2]     # the server may have account 1 or 2
        laptop: [1]        # a target not named gets no Codex sign-in
```

## Signing in headless

The hub runs on an always-on machine with no browser; the person opens its web UI from their own browser and does
every sign-in there. Both of Claude Code's flows work that way:

- `claude auth login --claudeai` (with `CLAUDE_CONFIG_DIR` and `CLAUDE_SECURESTORAGE_CONFIG_DIR` set to the account's
  private folder) prints `If the browser didn't open, visit:`, the sign-in URL (one opaque query token), then
  `Paste code here if prompted >`, and reads the code from stdin. It works with a plain pipe; no terminal needed.
- `claude setup-token` draws a terminal UI: `Browser didn't open? Use the URL below to sign in`, the URL, and a
  `Paste code here if prompted` box. It needs a pseudo-terminal, and it shows the year-long token on screen at the
  end, where the hub reads it.
- A code cut short gets `That doesn't look like the full code. Copy all of it, including the # in the middle.` and the
  prompt waits for another; a refused one gets `Couldn't log in: That code wasn't accepted…` and exits 1. In
  `setup-token`, a refused code leaves the screen on `Press Enter to retry`, which the hub treats as a failure. A
  terminal UI places text with escape codes, so the hub reads that screen through a terminal emulator (`vt100`).
- Still to confirm with a real sign-in: that the page shows a code after signing in when the hub's localhost callback
  can't be reached, and that the pasted code lands in the account's folder. Sign-in URLs and codes are as sensitive as
  tokens: never logged or published.

## Every account in a menu bar: `fleetlayer-claude-accounts` for CodexBar

[CodexBar](https://codexbar.app) (a macOS menu bar app for AI usage limits) can show several Claude accounts from an external program that
prints claude-swap's account list. `fleetlayer-claude-accounts` is that program for the accounts the hub manages: one
row per `claude.signin_age` reading, with the newest `claude.usage` from any node, so every account shows on every
machine whether or not it holds a sign-in.

Set it up in CodexBar: Settings > Providers > Claude, turn on "Read accounts from claude-swap", put the binary's full
path (`~/.local/bin/fleetlayer-claude-accounts`, expanded) in "claude-swap executable", and leave Source on
claude-swap. It needs this machine's node running and linked, a control plane and a hub, and this node allowed to
`read` the hub's node.

- `--list --json`: claude-swap's schema v1, `supportsAccountSwitching: false` and no active account (each session's
  account is the rotator's choice, not one machine-wide account). Windows the account doesn't have are left out (no
  5-hour window on some plans); each model's own week (`Fable`) is a `scoped` row; reset times are normalised to whole
  seconds, and one that isn't a time is dropped, since CodexBar refuses the whole list over a bad one.
  `usageFetchedAt` is when the usage was measured, so an old reading doesn't look fresh.
- **Status:** `token_expired` when this machine's `claude.token_health` check fails or the setup token's year is up
  (a check that met the account's usage limit isn't a failure: the account is `ok`, with its usage and reset times, so
  CodexBar shows when it resets);
  `relogin_required` when the hub has no sign-in for the account, its last poll needed one, or the sign-in's 30 days
  are up (the hub can't poll its usage); `unavailable` with no usage reading yet; else `ok`.
- **Failures** print `{schemaVersion: 1, error: {type, message}}` and exit non-zero: `NodeUnreachable`,
  `NoAccounts` (no hub readings this node may read), `Timeout` (10 seconds). `--switch-to` always fails with `SwitchingUnsupported`.
- It's a short run on each refresh, nothing in the background: what keeps the figures fresh is the hub's poll, which
  has its own heartbeat.
- Codex and Gemini can get their own binary over the same code (`crates/fleetlayer-accounts`, a `Provider` naming the
  reading kinds) once CodexBar takes an external account list for them.
