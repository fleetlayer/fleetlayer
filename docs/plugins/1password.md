# fleetlayer-1password

Agents need tokens: a GitHub token for `gh`, a cloud API key for Terraform, a database password for a script. The
usual way to get them out of 1Password is a service-account token in each agent's shell and `op run`. That token
opens every item in its vaults, so every agent holding it can read all of them, and making a vault and a token per
agent to narrow it is more work than anyone does.

`fleetlayer-1password` holds the service-account token under a Unix user of its own, where agents can't read it. You
grant items to roles, item by item. Each role's node gets exactly its items, encrypted end to end, and again within
minutes whenever one changes in 1Password. Items you'd rather approve one run at a time are granted "ask each time"
instead: an agent asks with a reason, and you approve the whole run once, with Face ID on your phone or Touch ID on
your Mac ([below](#ask-each-time)). It ships with Fleetlayer as `fleetlayer-1password`; how it fits with the
rest of Fleetlayer's secrets is on [Credentials](../credentials.md).

> **A role is a Unix user with its own node.** Every process of one user can read what any of its sessions can, so a
> grant goes to a role, never to a session: sessions start, end and get renamed all day, and a new session in a role
> has its secrets with no setup. Which session used a secret can't be enforced inside a role.

## What you need

- 1Password's command line, `op` (2.x), on the source machine. It's 1Password's own program, free to use; the plugin
  runs it with the token in its environment, never on its command line.
- A [service account](https://developer.1password.com/docs/service-accounts/) with read access to the vaults holding
  the items you'll grant. One service account for all of them is fine: what each role gets is decided here, not by the
  vaults the token can see.
- A Unix user for the source (`fleetlayer-1password`, say) with its own Fleetlayer node, on an always-on machine. The
  token file belongs to that user, mode 0600. Agents run as other users and can't read it.

## Configuration

On the source's node (the 1Password user), in `node.yaml`:

```yaml
plugins:
  - name: 1password
    command: fleetlayer-1password
    grants: [sync.publish, reading.publish]
    config:
      source:
        token_files: [~/.config/fleetlayer/1password/token]
        roles:
          - role: everyday                 # a name for people and readings
            nodes: [agents, mac-agents]    # the same role on two machines: each node gets its own encrypted copy
            read:
              - op://github/deploy-bot/token
              - op://cloudflare/dns-edit/credential
          - role: infrastructure
            nodes: [infra]
            read: [op://terraform/aws-deploy/access-key]
            ask: [op://terraform/aws-deploy/secret-key]   # each run asks you first
          - role: web
            nodes: [agents]
            fill: [op://web/staging-admin/password]       # typed into its sign-in page for the agent, never read
        fill_hosts: [mac]                  # the browser hosts that may type values for agents
```

| Field | Default | What it is |
|---|---|---|
| `token_files` | | One service-account token file per 1Password account, mode 0600 (a token file others can read is refused). Each reference is read with the token whose account has its vault (refer to a vault by its ID if two accounts share a name) |
| `roles` | | Each `role`, its `nodes`, the items it may `read` (delivered ahead and kept there), the items it may `ask` for (read for one run at a time, once you approve it) and the items it may `fill` (typed into a matching sign-in page by your browser, once you approve it, and never read) |
| `fill_hosts` | none | The nodes of your shared browsers that may receive values to type for agents ([Fill a sign-in form](#fill-a-sign-in-form)). Needed once any role has `fill` items |
| `op` | `op` | 1Password's command line, when it isn't on `PATH` |
| `every_minutes` | 5 | How often it checks 1Password for changes |
| `resend_hours` | 12 | It sends again after this long even when nothing changed, so targets can tell it's alive |

References are 1Password's own: `op://<vault>/<item>/[<section>/]<field>`, vault and item by name or ID, with
`?attribute=otp` and the like allowed. A node in several roles gets all of their items in one bundle.

On each role's node:

```yaml
plugins:
  - name: 1password
    command: fleetlayer-1password
    grants: [reading.publish]
    config:
      receive:
        from: secrets                       # the source's node: bundles from any other node are refused
        write:                              # optional: files for tools that read one
          - { format: env, path: ~/.config/fleetlayer/secrets/github.env, values: { GITHUB_TOKEN: op://github/deploy-bot/token } }
          - { format: file, path: ~/.config/fleetlayer/secrets/aws-key, ref: op://terraform/aws-deploy/secret-key }
```

`receive: {from: secrets}` with no files is enough: agents then use the items through `fleetlayer secrets run` (below),
and nothing is written but the node's registry.

| Field | Default | What it is |
|---|---|---|
| `from` | | The source's node. Required: any node can run a plugin called `1password` and publish a bundle named after this node, so a bundle from any other node is refused (and shows as a problem for a day) |
| `write` | none | Files to write: `format: env` with `values` (variable → reference), or `format: file` with one `ref` |
| `stale_hours` | 48 | Report a problem when nothing has arrived for this long |

Each file is mode 0600 (a missing folder is made 0700), replaced in one rename, and never written over a file that's
already there and wasn't written by this plugin. A file whose references are no longer delivered (the grant was taken
away, or the item removed from 1Password) is removed. A value with a line break can't go in an env file; write it as
a `file`.

## Using the items

Agents on a role's node use items by reference, so values never appear in their commands:

```sh
GITHUB_TOKEN=op://github/deploy-bot/token fleetlayer secrets run -- gh api user
fleetlayer secrets run --env-file .env -- terraform plan     # .env lines like AWS_SECRET_ACCESS_KEY=op://terraform/aws-deploy/secret-key
```

That's `op run`'s job, from what the role was granted and with no 1Password token on the machine. The command's output
comes back with every delivered secret replaced by `[REDACTED <reference>]`. A reference the role wasn't granted is
refused, with a message saying so. `fleetlayer secrets list` shows what this node has.

A value can go in as a file instead: `NAME=file:op://vault/item/field` sets `NAME` to the path of a file holding the
value. Only you can read the file (mode 0600, in a 0700 folder under `$XDG_RUNTIME_DIR` or the temporary folder), and
it's removed when the run ends, including when the run is hung up or sent TERM (a closed tab, a restarted session):
the command gets the signal too, and the run waits for it. Only a KILL leaves the file, and the next run removes it.
It works for read and ask-each-time items, on the command line and in env files. Use
it for a value over 128 KiB, such as a Terraform state: Linux allows no more in one environment variable, so a run
that puts one there is refused before anything runs, and the refusal names the `file:` form.

A role that runs the 1Password Terraform or OpenTofu provider with a service account token of its own (delivered this
way, as `OP_SERVICE_ACCOUNT_TOKEN`) can hit a 1Password error 500, `failed to auth.SRPVerifyWithHeaders`, when the
provider signs in for several reads at once. Run the plan and apply with `-parallelism=1`; it's slower but the
sign-ins stop failing.

## Asking the person to paste a secret

When an agent needs a secret only the person can get (a token they generate, a vendor's API key), it asks them to
paste it into 1Password, never into the chat. `fleetlayer secrets link` gives that request a link that opens the item
in the 1Password app, on a Mac or a phone (1Password.com where the app isn't installed):

```sh
$ fleetlayer secrets link "op://agents/hetzner/token"
https://start.1password.com/open/i?a=<account>&v=<vault>&i=<item>&h=example.1password.com
Made the item, with "paste-the-value-here" in the field. Vault agents, item hetzner, field token (op://agents/hetzner/token).
```

- The link is 1Password's private link, built from IDs only (`op whoami` and `op item get`); no value is ever printed.
- An item that isn't there is made first: a Secure Note whose field (concealed) holds a placeholder, which the person
  replaces and saves. An item without the field gets the field. `--no-create` makes nothing and fails instead.
- It runs the machine's own `op`: signed in as a service account (`OP_SERVICE_ACCOUNT_TOKEN`) that may write the vault,
  or as the person (`--account` picks one account of several). A role's node with no `op` asks a session on a machine
  that has one.
- `--json` prints one object: `link`, `vault`, `item`, `field`, `reference`, `created_item`, `added_field`.

The request then gives the link, the vault, the item and the field, in a `fleetlayer ask --done` (a Done button they press once it's pasted) or a task on the
person's list. The phone app shows it as a link you tap.

## Ask each time

An item granted under `ask:` is never delivered ahead. Each run that needs it asks you first, with its reason:

```sh
fleetlayer secrets run --why "apply the database firewall change" --env-file .env -- ansible-playbook site.yml
```

`fleetlayer secrets run` collects every 'ask each time' reference the run needs (from the environment and the env
files) into **one request** ("deploy on studio wants a secret from 1Password"). You see who asks, every reference,
the command, the folder and the reason, and approve or refuse the run once, under Needs you on your phone or the
dashboard, or on your Mac ([Approvals](../approvals.md)). The command waits for you (`--wait`, ten minutes by default, through a control plane restart too) and runs as soon as you approve. A run without `--why` is refused
before anything is sent. `$FLEETLAYER_WHY` works too.

How it works:

- **The source shares one tool, `reveal`**, behind the [MCP gate](../access-control.md#the-mcp-gate). Each call is
  named by its set of references (the SHA-256 of the references, sorted, one per line), so a request covers exactly
  that set.
- **The source checks the caller's node has an `ask` grant for every reference**, reads them with its service-account
  token, and encrypts them end to end to the caller's node key. They cross the control plane only as ciphertext, are
  opened by the node on the caller's machine, and live only in that one run's environment. The command's output is
  redacted of them like any delivered secret.
- **Every request and every answer is in the audit log.** The source also keeps `reveals.log` in its state folder:
  when, which session, which references, the reason, the command and the outcome. Values never appear there.
- **The command and the reason are the agent's stated purpose, not a lock.** You see them, they're in the audit log,
  and an approval covers exactly that request. But once the values reach the agent's machine, nothing stops the
  agent using them for something else. Grant `ask:` items to a role whose agents you'd trust with them for the
  length of a run, and rotate an item if a run looks wrong afterwards.

On the source's node, share the tool and turn the gate on:

```yaml
tools:
  - name: 1password
    command: fleetlayer-1password
    args: [reveal, --caller, "{caller}"]
    allow: ["*@infra", "*@mac-agents"]       # the nodes of roles with ask: grants
    check_calls: true
    always_ask: [reveal]                      # every call asks you, whatever the policy allows
    call_targets:
      reveal: ["/set"]
```

The plugin needs the `sync.publish` grant, which it has already for bundles. `always_ask` puts every call to you even
under a policy that allows it, so 'ask each time' never depends on an `ask:` rule. A `deny:` rule still refuses it.
Without `check_calls: true` and `always_ask: [reveal]`, the `reveal` server refuses every call, so a
misconfiguration fails closed: the node tells it which of its tools always ask (`FLEETLAYER_ALWAYS_ASK`), and no
caller can set that. Each approval is for that one call (`once`), unless an `ask:` rule gives a hold:

```yaml
ask:
  - who: "*"
    can: call
    to: "tool:1password/reveal/*@secrets"
    for: once        # or 10m: the same call again, for ten minutes
```

An approval, held or not, covers exactly the call you saw: the same session, references, command, folder and reason.
A call that differs in any of them is a request of its own, even while the first one waits. A hold (`for: 10m`) only
saves you approving the identical run twice, such as a script that retries. A `once` approval goes only to the call
that waited for it: a run that stops waiting (it timed out, or you pressed Ctrl-C) withdraws its request, approving it
then grants nothing, and the next run asks again ([Approvals](../approvals.md)).

### A whole run's 1Password access

Some tools need a 1Password account, not a few values: `op inject`, `op item create`, or the 1Password Terraform
provider writing items. For those, grant one item under `ask:`: a service-account token whose account has the vaults
the run needs. Pass it as `OP_SERVICE_ACCOUNT_TOKEN`:

```sh
OP_SERVICE_ACCOUNT_TOKEN=op://infra/terraform-provider/credential \
  fleetlayer secrets run --why "plan the monitoring component, no apply" -- ./scripts/terraform.sh monitoring plan
```

You approve the run once, and every `op` call in it uses that account. The source's own token needs to read only the
vault holding this token. Scripts that sign in first (`op whoami || op signin`) must skip that step when
`OP_SERVICE_ACCOUNT_TOKEN` is set. They must also unset `OP_ACCOUNT` for the Terraform provider, which refuses an
account and a token together.

## Fill a sign-in form

An agent working in your [shared browser](../guides/browser.md) can have a password typed into a sign-in page for it,
without ever seeing the password. You approve each fill with Face ID, Touch ID or a passkey, seeing the item, the
site and the agent's reason. It suits a staging admin or a vendor dashboard the agent should sign in to now and then,
when it shouldn't hold the password itself.

The agent calls the browser's `browser_fill_secret` tool with the password field from its snapshot, the item's
reference and a reason. Then:

1. **The browser's node focuses the field** and asks the browser bridge where it is. The bridge looks from its own
   isolated world, where the page's scripts can't fake the answer, and replies with the frame's origin
   (`https://login.example.com`), and only for a focused password field.
2. **The node calls the source's `fill` tool** as itself, naming the agent it acts for and that origin. You approve
   the call. The source checks that the call comes from the browser's node itself (`-@<node>`, never one of its
   sessions) and that it's one of its `fill_hosts`, that the agent's node is granted the item as `fill` or `ask`, and
   that **the item is saved in 1Password for that site**: the same scheme and port, and the item's host or one under
   it (`login.example.com` for an item saved for `example.com`). An item with no website is never filled. It then
   encrypts the value end to end to the browser's node, with a one-time value the node sent, so an answer kept from an
   earlier approval can't be used again.
3. **The bridge types the value**, again in its isolated world, after checking that the focused field's frame still
   has that origin. The value travels from the node to the bridge encrypted with the connection's own key, so neither
   Playwright nor the page holds it in the clear before it lands in the field. It goes in through the input's own value
   setter, with `input` and `change` events, so sign-in forms built with React and the like see it. The form is
   submitted when the agent asks (`submit: true`).

Only password fields are filled. The agent types the username itself. Playwright's page snapshots show a password
field's value, so the browser's node replaces a value it typed with `[FILLED <reference>]` in everything the browser
sends that agent. It also redacts the value from everything else it sends from then on, as it does for delivered
secrets: if it turns up anywhere else, it's replaced with `[REDACTED <reference>]` and the node reports it.

On the source's node, add `fill` to the `1password` tool's calls that always ask, and let the browser's node use it.
The browser's node calls as itself, so its caller is `-@<node>`:

```yaml
tools:
  - name: 1password
    command: fleetlayer-1password
    args: [reveal, --caller, "{caller}"]
    allow: ["*@infra", "-@mac"]               # -@mac: the browser host's node, filling for agents
    check_calls: true
    always_ask: [reveal, fill]
    call_targets:
      reveal: ["/set"]
```

On the browser's node, turn the tool on in the shared browser's settings:

```yaml
tools:
  - name: browser
    # … Playwright MCP, as in the browser guide
    fill_secret:
      via: 1password@secrets                  # the source's tool
```

The control plane's policy must also let `-@mac` use `tool:1password@secrets`, as it does each role's agents.

What it protects, and what it doesn't:

- **The value never reaches the agent's context, its transcript or its machine.** It goes from the source to the
  browser's node, encrypted end to end, and from there into one field of one page on a site the item is saved for.
- **A page can't trick the fill into another site.** The origin comes from the bridge's isolated world, 1Password
  checks it against the item's websites, and the bridge checks it again before typing.
- **An agent that can read the page's code or traffic can read the password.** Playwright's `browser_evaluate` runs
  in the page, where the filled field's value is there to read, and `browser_network_request` shows the sign-in
  request's body. The node's redaction catches the plain value, not one the agent or the page encodes first. For
  agents you wouldn't trust with the password, deny those tools on the browser:
  `tools: {deny: [browser_evaluate, browser_network_request, browser_network_requests, browser_console_messages,
  browser_find]}` (`browser_find` searches field values with a pattern, so it can test a password piece by piece;
  `browser_run_code` is always denied). The node warns at each connection while any of them is allowed.
  `browser_fill_secret` still works, since the node's own evaluations don't go through that filter.
- **An item saved for a whole hosting domain** (`github.io`, `vercel.app`) matches every site under it, anyone's. Save
  items for the site's own address, and read the origin in the approval before you approve.
- **The browser's node is trusted with the value**, as it is with the browser itself. Other agents running as the
  same Unix user on that machine could ask for a fill in another agent's name. You still approve each fill and see
  which agent it names, but keep agents off the browser host's Unix user.
- **Frames from another site in their own process** (out-of-process iframes) aren't reached. A sign-in form in such a
  frame is filled by you, or opened in its own tab first.

Every fill is in the audit log and in the source's `reveals.log`, never with the value.

## Approving it, and who may read what

The source's first bundle to each node waits for your approval, like any sync (the default access policy's `ask:` for
`sync`; [access control](../access-control.md)). `fleetlayer readings sync.status` on the source shows a waiting node
and the command that approves it. Your access policy decides which nodes may receive the plugin's bundles at all
(`sync:1password/<node>@<node>`). Each delivery is written to the control plane's audit log; values never appear in
logs, messages, readings or the plugin's state files.

Also limit who may send these bundles at all, so a node other than the source can't even try:

```yaml
deny:
  - who: "*"
    except: ["-@secrets"]          # the source's node
    can: [sync]
    to: ["sync:1password/*@*"]
```

`fleetlayer secrets grants`, from any node that may read the source's readings, lists every role, its nodes and its
items. Grants live in the source's own `node.yaml`, under a user the agents can't write to.

## Taking a grant away

Remove the reference (or the role, or a node from a role) and restart the source's node. Within a round, each node
affected gets a new bundle without it: the plugin drops it from the node's registry and removes any file that needed
it. A node that loses every grant gets an empty bundle. The source keeps such a node in
`~/.local/state/fleetlayer/1password/source.json`, and sends it that bundle again each round, until the node has
applied it: a node that was offline or waiting for approval still loses its items, even if the source restarted
meanwhile.

Whatever an agent already read could have been copied: rotate the item in 1Password if that matters.

## Monitoring

The plugin reports whether it does its job (`fleetlayer status`, the `plugin.status` reading, the node's heartbeat):

- **Source:** its `reveal` socket not listening (the source can't answer 'ask each time' requests), a token file it
  can't read, `op` missing or failing (no network, a rate limit, a refused token), a
  granted item that isn't in 1Password (renamed or removed), or a reference that's ambiguous (two items with the same
  title, two accounts with a vault of the same name: refer to it by ID). A problem with one reference holds up only
  that reference: an item that can't be read keeps going out with its last value, and a node granted an item that has
  never been read waits for it rather than getting a bundle without it. Only 1Password's own "isn't an item", "isn't
  a vault" and "does not have a field" remove an item from targets; no other error does.
- **Target:** a file it couldn't write, a file whose item isn't delivered, or nothing arrived for `stale_hours` (the
  source is down, no role names this node, or its delivery isn't approved).

Readings, which never hold values:

| Kind | Key | Data |
|---|---|---|
| `secrets.grants` | `1password/<role>` | `{source, role, nodes, items: [{ref, access}]}`, where `access` is `read`, `ask` or `fill` |
| `onepassword.source` | node | `{node, items: [{ref, updatedAt, delivered}], version, publishedAt, readAt}` |
| `onepassword.receive` | node | `{version, appliedAt, readAt, items: [{ref, updatedAt}], files, missing, problem}` |

A 1Password service account has hourly read limits (`op service-account ratelimit` shows them). The plugin reads each
vault's item list once a round and reads an item again only when its version changed, so a few dozen grants checked
every five minutes stay far below them.

## The bundle

`1password/<node>`, one item, `secrets.json`: `{node, readAt, secrets: [{ref, value, updatedAt}]}`, where `updatedAt`
is when 1Password last changed the item. A bundle is the node's complete set. Versions come from a counter kept in
the source's state folder, so they keep going up when the clock steps back or the source moves.

## Moving it

The source keeps its state in `~/.local/state/fleetlayer/1password/` and its settings in `node.yaml`. To move it: stop
its node, copy the token file (encrypted end to end, or through 1Password itself: it's a service-account token you can
also make again), the node's config folder (its key) and that state folder, start it on the new machine, and remove the
old node's token file. `fleetlayer move 1password <machine>` (or moving the whole node) carries the plugin's token files
and state folder with it.