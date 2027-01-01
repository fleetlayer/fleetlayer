# Credentials: how Fleetlayer keeps secrets

Agents need credentials to do real work: a Claude sign-in, a GitHub token, cookies for a site, a cloud API key. Each
one is a risk wherever it sits, because anything that can read it can use it. This page says how Fleetlayer handles
them: what works today, checked against the code, then what's still coming, and last what none of it covers.

## The principles

- **Off by default.** Most people start with a token in their shell, and Fleetlayer never forces more. It says what's
  at risk in plain words, and one request to an agent sets the rest up: the skills carry the steps, so nobody has to
  learn a secrets system first.
- **Roles, not sessions.** Sessions start, end and get renamed all day, so nothing is configured per session. Access
  belongs to a **role**: a Unix user with its own node, because that's the boundary the machine enforces. A handful of
  roles covers most fleets (everyday work, untrusted input, a trusted runner, infrastructure), and a new session in a
  role has that role's secrets with no setup. Which session used a secret is still recorded in the audit log.
- **The control plane holds no credentials.** Secrets live on machines you control and travel only encrypted end to
  end, to the key of the machine that needs them.

## How it works today

### The control plane never holds your credentials

The control plane connects your machines, but it never sees the credentials agents use. Claude sign-ins, cookies and
API tokens live only on machines you control. When one machine needs a credential another holds, it travels as a
**sealed bundle**, encrypted end to end:

- Every node has its own key pair ([age](https://age-encryption.org) X25519). The private key never leaves the node's
  config folder, which only its Unix user can read.
- The sending node encrypts the bundle to each target node's public key before anything leaves the machine. The
  control plane relays ciphertext it can't read, and **never stores it**.
- The sender pins each target's key the first time it seals to it, and refuses a changed key until a person removes
  the old pin. A control plane that lied about a node's key couldn't read what's sent to it after that. The first
  seal trusts the key it's given, so check a new node's key fingerprint (`keyFingerprint` in
  `fleetlayer status --json`) before trusting it with secrets.
- By default, the first bundle from each source to each target waits for a person's approval.
- Status flows back to the sender ("applied", or the error). Content never flows back.

What the control plane does store: hashes of the tokens nodes and webhooks use to reach it, and the signing secret
of each webhook endpoint you give one (GitHub's, a Sentry integration's, a CircleCI webhook's), which it needs to check
the sender's signature. A signing secret lets someone forge a delivery to its own endpoint, and nothing more. The mechanism is in
[sync and sealed secrets](protocol.md#8-sync-and-sealed-secrets).

### One shape for every secret

Claude setup tokens, browser cookies and 1Password items go the same way:

1. **A source** holds the secret: the AI auth hub, the browser on your laptop, a password manager.
2. **A grant** says which role gets it, never which session (see the principles above).
3. **Sealed delivery**, as above. Your [access policy](access-control.md) decides which nodes may receive which
   bundles (`sync`).
4. **A writer** on the target puts it where tools look: an env file, a file, a keychain item. Each file is mode 0600,
   replaced in one rename, and never written over a file a person made.
5. **Readings** say when each secret last arrived and when it expires, never its value. The control plane's audit log
   records every delivery, never the value.

Every plugin that writes secrets on a node also lists them in the node's **registry**
(`~/.local/state/fleetlayer/secrets/`, readable only by the node's user), by reference: `op://vault/item/field`,
`cookie://x/ct0`, `claude://account/2`. That's how the node knows what to scrub, and what `fleetlayer secrets run` may
fill in.

### Secrets that ask you each time

Some secrets you'd rather not leave sitting on an agent's machine: a production database password, a cloud key that
can delete things. The 1Password plugin can grant an item "ask each time" instead of delivering it. An agent asks
with a reason (`fleetlayer secrets run --why "…" -- <command>`), and the whole run's references reach you as one
request. You see the session, the references, the command and the reason, and approve it with Face ID on your phone
or Touch ID on your Mac ([Approvals](approvals.md)). Only then does the source read the items, seal them to that
machine's key and hand them to that one run. Nothing stays behind for the next run.
[1Password: ask each time](plugins/1password.md#ask-each-time) has the setup.

### Claude sign-ins: year-long setup tokens, encrypted end to end

A normal Claude sign-in can't be shared: each refresh revokes the copy on every other machine. So the Claude accounts
plugin keeps one hub on an always-on machine you control. The hub holds each account's sign-in and a setup token
(`claude setup-token`: it lasts a year and can only run Claude). It sends the setup tokens to every machine as a
sealed bundle, encrypted end to end. Each machine writes them into account slots, readable only by its user, and checks that each one
works. Sessions everywhere use the same accounts without anyone copying a sign-in folder.
The same hub shares a ChatGPT Plus or Pro sign-in with Codex on every machine with `codex: true`. The hub keeps its
refresh token, and each machine gets only a short-lived access token, so no machine can sign the others out
([Codex sign-ins](plugins/ai-auth.md#codex-sign-ins)).
[Many AI accounts on many machines](guides/ai-accounts.md) covers the setup.

### Signed-in browser cookies, only where you send them

Some tools act as you on a website with your browser's cookies. `fleetlayer-cookies` reads the cookies of the sites
you list (and only the cookie names you list, if you list them) on the machine with your browser. It sends them encrypted
end to end to the machines you name, which write them where the tool looks. When an agent only needs to look at a page or click
through it, [your shared browser](guides/browser.md) is better: the cookies never leave your laptop.
[fleetlayer-cookies](plugins/cookies.md) has the details.

### Secrets from 1Password, granted per role

`fleetlayer-1password` delivers 1Password items to the roles you grant them to. It runs under a
Unix user of its own and holds the 1Password service-account token there, so no agent holds a token that opens a whole
vault. A grant names items (`op://github/deploy-bot/token`) and the nodes of a role, so vaults become a way to
organise items, not a way to control access, and nobody makes a vault or a token per agent. Each node gets exactly its
items, sealed to its key, again within minutes whenever one changes in 1Password, and loses them (files included) when
a grant is taken away. [fleetlayer-1password](plugins/1password.md) covers the setup.

### Using a secret without seeing it

Agents use a delivered secret by its reference, so the value never appears in their commands or
their context:

```sh
fleetlayer secrets list                     # what this role has, by reference
GITHUB_TOKEN=op://github/deploy-bot/token fleetlayer secrets run -- gh api user
fleetlayer secrets run --env-file .env -- terraform plan    # lines like NAME=op://vault/item/field
```

`fleetlayer secrets run` replaces `op run`: every environment variable and `--env-file` line whose value is a
delivered reference gets the value, a reference the role wasn't granted is refused with a message saying so, and the
command's output comes back with every delivered secret redacted (`--no-masking` passes it through untouched).
`NAME=file:<reference>` sets `NAME` to the path of a file only you can read, which holds the value and is removed when
the run ends. Use it for a value over 128 KiB, which Linux won't take in an environment variable
([Using the items](plugins/1password.md#using-the-items)).
`fleetlayer secrets grants` shows who may read what across the fleet: each source publishes its grants (role, nodes,
references) as a reading. `fleetlayer secrets forget` removes everything delivered to this node; the next delivery
puts it back.

Secrets kept in [OpenBao](https://openbao.org) are read the same way, as `bao://<mount>/<path>#<field>`, with no
OpenBao token on the machine: each run, the node gets a token about itself, lasting a few minutes, from the sign-in
service (which trusts the node's own key once an admin confirms it with their passkey) and logs in to OpenBao with it.
OpenBao's policy for the node decides what it reads, and its audit log names the node ([OpenBao with
Fleetlayer](guides/openbao.md)).

A project that declares its secrets in a [secretspec](https://github.com/cachix/secretspec) `secretspec.toml` can
take them from Fleetlayer too: `fleetlayer://` is a secretspec provider answering from the same grants, ask-each-time
items included ([secretspec with Fleetlayer](guides/secretspec.md)).

### Handing a secret to a session

When an agent needs a key that's in no secrets source (an API key you just made, a password someone sent you), don't
paste it into the chat: the chat goes to the model's provider, into the transcript and the fleet view. Put it on the
agent's node instead:

```sh
fleetlayer secrets put openai --node laptop --env OPENAI_API_KEY --session app-builder
# The value of openai for laptop:            (typed hidden; or piped: op read … | fleetlayer secrets put …)
```

- **Sealed and signed where you type it.** The node you run the command on seals the value to the target node's keys
  (pinned, anchored and post-quantum-proven the same way as for any sealed bundle) and signs it with its own key
  inside. The control plane relays only that ciphertext: it sees the name, who put it and where, and nothing else, and
  keeps none of it.
- **The control plane can't forge one.** The target checks the signature with the key it holds for the putting node (the one
  confirmed at the sign-in service, or else the one it saw the first time that node put something, in
  `~/.local/state/fleetlayer/put-senders.json`), and checks that what's signed names this node, this name and the node
  the control plane says sent it. A rebuilt putting node gets a new key: the target refuses it until its entry there is
  removed.
- **Proof it arrived.** The target answers with a receipt only it could make (a hash of a nonce sealed inside), and the
  command fails if the receipt is missing: a control plane can't say "done" for a put it dropped.
- **The target must be online.** A put to a node that's offline is refused ("laptop is offline; try again when it's
  back"): nothing waits anywhere to be sent later.
- **Kept on the node, for its role.** The node keeps it with every other secret delivered to it, in its secrets
  registry (`~/.local/state/fleetlayer/secrets/put.json`, mode 0600, readable only by the node's Unix user), so it's
  still there after a restart. It's `secret://<name>` there, scrubbed from everything that leaves the node like any
  delivered secret. `fleetlayer secrets run` fills it in, and sets the variable chosen with `--env`: only a
  credential's name (ending in `_KEY`, `_TOKEN`, `_SECRET`, `_PASSWORD`, `_PASS`, `_PAT` or `_CREDENTIALS`), never one
  that changes how programs run (`LD_PRELOAD`, `NODE_OPTIONS`, `PATH`, a proxy). `--file <name>` also writes it to
  `~/.local/share/fleetlayer/secret-files/<name>` (a bare file name, mode 0600, in a folder nothing runs from, never
  through a symlink). Values under 8 characters are too short to scrub, and the command warns about them.
- **The session hears its name.** With `--session`, that session is told a secret named `openai` is there and how to
  use it, never the value.
- **Replace or remove.** Putting the same name again replaces it, and only the node that first put a name may replace
  or remove it; `fleetlayer secrets remove openai --node laptop` takes it away, file included, and
  `fleetlayer secrets remove openai` on the laptop itself removes it whoever put it. A copy can't be replayed: what's
  sealed names the node, the name and when it was sealed, and the node refuses one older than 10 minutes, or not newer
  than the last put or removal of that name it holds. At most 200 put secrets on a node.
- **Who may.** The policy's `put_secret` verb, on `secret:<name>@<node>`, checked for the putting node (`-@<node>`):
  every session on that node shares it, since the node is the trust boundary. By default an agent's node may put on its
  owner's nodes, and its first put to a node asks the person, like `sync`; a session listed in `untrusted:` never may
  ([access control](access-control.md)).

- **From a person's device.** A phone or laptop app puts a secret the same way, sealed and signed on the device, with
  the device's approver key (the one it signs approvals with) in place of a node's. The target checks that signature
  with the key the sign-in service pinned for that person, asked live (never a key the control plane hands it), in its own
  tenant, and takes the put only from the node's owner as an admin confirmed it there (`fleetlayer identity status`
  shows it), or from a person listed in node.yaml (`identity: {put_secrets_from: [p_…]}`, by ID). A name a person put
  stays theirs: a node can't replace it, nor a person a name a node put, and not even the owner replaces a name a
  listed person put (they remove it on the node itself, `fleetlayer secrets remove`, and put their own). The device
  signs the fleet it puts in, and names the node by its own name. A variable another put secret sets stays that
  secret's: a second put naming it is refused. A node that isn't enrolled for workload
  identity, or whose owner can't be checked right now, refuses every device put. The device sends it to the control plane's
  `POST /v1/secrets/put` with its device token, checked as the person's `put_secret`. In the Fleetlayer phone app it's
  **Send a secret** in a session's menu (on your own machines, once the phone approves): a name, the secret, and the
  variable its sessions get, then Face ID or a fingerprint. The session is told the secret is there, never what it is.

- **From a browser, with your passkey.** The dashboard's Machines tab (under Fleet) links to a form on your sign-in service
  (`/account/secrets`) that puts a secret on one of your machines from any browser. The page seals it in the browser
  to the machine's two keys as the machine bound them at the sign-in service (signed with its workload key, never the
  control plane's copy), and your passkey signs it through WebAuthn: its challenge is the SHA-256 of
  `fleetlayer-secret-put/passkey/1\0` and the put, so no sign-in or other assertion can stand for one. The sign-in
  service passes the sealed copy to the control plane (`POST /v1/signin/secrets/put`, its own token, audited as through
  the put form), which hands it to the machine. The machine asks the sign-in service for that passkey's public key
  (`/workload/passkeys/<tenant>/<id>`, every time, so a removed passkey stops at once, and someone who left as soon
  as the control plane says so) and checks the assertion itself:
  a `webauthn.get` from the sign-in service's own origin, never inside another site's page, for its relying party, with
  you present and verified, over exactly this put. Then the same rules as a device's put: your own machine, or one
  whose `put_secrets_from` lists you. The page says it's done only when the machine's receipt (a hash of the nonce
  sealed inside) comes back, never on the control plane's word alone, and a link to a machine that isn't yours says
  whose it is. Two things to know: whoever serves the page (your sign-in service) could read the
  value as you type it, the same trust it already has as the keeper of your passkeys; and your passkey's prompt shows
  only the site, never what it signs, so the page decides what you approve: check the machine and the name before you
  use it.

### Scrubbing what leaves a node

The node knows exactly which secrets it delivered, so it removes exact matches, with no
guessing, from everything it sends the control plane: messages, events, readings, session titles, summaries and
catch-ups. A match is replaced by `[REDACTED <reference>]`, such as `[REDACTED op://github/deploy-bot/token]`. It
matches the forms a value takes once something has encoded it:

- the value itself, and without a trailing newline;
- JSON-escaped, once and twice (a value in a JSON string, and in JSON carried inside a JSON string, as transcripts
  and tool results do);
- URL-encoded;
- base64, standard and URL-safe, wherever it starts in a longer encoded text;
- for values of 32 characters or more, a long prefix (half the value, at least 16 characters), so a token cut short
  on screen is still caught.

Values shorter than 8 characters aren't matched (too many ordinary strings would look like them); the
`secrets.delivered` reading lists them under `tooShort`.

**A match means the secret has already leaked**: it was on a session's screen and went to the model's API before the
node caught it on the way out. So the node also logs it (by reference and form, never the value), publishes a
`secrets.redacted` reading and an event on the `secrets` channel for whichever agent watches for it, and fails its
heartbeat for a day with a message that says to rotate the secret. Rotate it: redaction keeps the value out of the
fleet view, other agents' messages and the control plane, but it can't take it back from the model provider or the
session's own transcript.

Transcripts are copied off machines for search and backups, so scrub the copy before it leaves:

```sh
fleetlayer secrets scrub /path/to/the/copy            # in place; --check only reports
fleetlayer secrets scrub --gitleaks /path/to/the/copy  # also what gitleaks finds, as [REDACTED gitleaks:<rule>]
```

It refuses the live folders (`~/.claude/projects`, `~/.codex/sessions`): rewriting a file a running session appends
to loses its lines. [gitleaks](https://github.com/gitleaks/gitleaks) (MIT) catches secrets nobody delivered, such as
a key pasted into a chat; it's optional, and has to be on `PATH`.

A shared MCP server's calls and results are scrubbed too: the node sharing the tool redacts the secrets
delivered to it from every line in both directions, before a call reaches the server and before a result reaches the
agent ([the MCP gate](access-control.md#the-mcp-gate)). A session's transcript read from another
machine (`_fleetlayer.dev/transcript/read`, which herdr-fleet uses) is scrubbed as plain text on the machine it's on,
before it's encoded, and so is a terminal's scrollback (`terminal.scrollback`, which a watcher may ask for). Not
scrubbed yet: the frames of terminal attach (`fleetlayer attach`), which carry the terminal's raw bytes, where a value
can be split between chunks, and show a person their own session; nor pages and apps.

| Reading | Key | Data |
|---|---|---|
| `secrets.delivered` | node | `{references, redacted, tooShort, errors}`: what the node redacts now (references only) |
| `secrets.redacted` | reference | `{reference, forms, hits, firstAt, lastAt, lastContext, action}` |
| `secrets.grants` | `<source>/<role>` | `{source, role, nodes, items: [{ref, access}]}` |

### Tools that hold their own sign-in

An MCP server with its own sign-in (a signed-in browser, a service's API) can run on one machine and be shared with
the fleet as a tool. Agents elsewhere call its tools through Fleetlayer and never see the token behind them. The
machine sharing it decides who may call it and which of its tools, refused calls never reach it, and every call is
logged with its caller ([tools at the level of their own tools](access-control.md#tools-at-the-level-of-their-own-tools)).

An MCP gateway that holds sign-ins for many services (Executor, for example) works the same way, behind
[the MCP gate](access-control.md#the-mcp-gate): its token stays with a node of its own Unix user, your policy decides
each call by what it does (`tools.google.gmail.send`), calls that change things wait for your approval, every call is
audited with its caller, and a delivered secret in a call or a result is redacted. [Executor behind
Fleetlayer](guides/executor.md) sets it up.

### Network access per role

A role's agents reach only the hosts on its list, through a proxy that reads the host name and
never decrypts the traffic. A host that isn't on the list is refused with a message that tells the agent how to ask.
The request goes to a person through the same approvals as everything else, and once approved it stays allowed. It
starts in a mode that only logs, so a week of real traffic builds the list before anything is blocked, and it keeps
restricted roles off your local network and tailnet by default. Linux only for now. [Network access per
role](egress.md) has the details, and [the guide](guides/egress.md) sets it up.

### Trust is per Unix user

A machine can only enforce boundaries between Unix users. Every process of one user can read that user's files and
act as any of its sessions, so Fleetlayer draws the line there too:

- **Agents that read strangers' text** (email, web pages, issues) run as their own Unix user, with their own node.
  They can't read a trusted user's node token, its key or the credentials delivered to it.
  [An agent that reads strangers' text](guides/untrusted-input.md) sets that up.
- **Anything trusted more than its neighbours** (a runner of approved actions, a service with wider rights) gets its
  own user and node too.
- **The access policy decides what each node's agents may do** across the fleet: whom they may message, which tools
  they may call, what needs a person's approval. Every decision is written to a tamper-evident audit log before the
  action happens ([Access control](access-control.md)).

### An admin role that's off until you start a timed window

An agent that can change everything sits in a role that's switched off: every request by it or
to it is refused, and nothing is delivered to it. It asks for a window (`fleetlayer role activate admin --for 1h`),
you approve, and its rules apply until the time is up. Then its sessions are closed, what was delivered to it is
removed, a hook takes away its sudo rule, and its node confirms; a window that didn't close cleanly shows as a health
problem. Every action in the window is audited with the window's ID. The rules are in [the admin
window](access-control.md#the-admin-window-a-role-thats-off-until-you-start-a-timed-window), and [the
guide](guides/admin-window.md) sets one up.

### Webhooks don't leak their own secret

A webhook address carries a secret in its path, so anyone who has it can send events. The control plane stores only
its hash, and removes the secret from everything it delivers, even when the sender echoes the address back (GitHub's
ping does). With a signing secret set, a delivery without a valid signature is refused. GitHub, Sentry and CircleCI
sign their deliveries, and any other sender can sign by the
[Standard Webhooks](events.md#webhooks-a-senders-deliveries-as-events) spec. The endpoint checks whichever signature
its sender uses. A leaked address can
be replaced without changing anything else ([CI results to the agent that pushed](guides/ci-results.md)).

## Post-quantum sealing

Secrets delivered to a node (Claude and Codex tokens, cookies, 1Password items) are sealed with two layers: age's
hybrid ML-KEM-768 + X25519 recipient inside, the node's long-pinned X25519 key outside. Someone who records the
ciphertext today can't open it later with a quantum computer, and a post-quantum key someone swaps in can't weaken
anything, since the outer layer still needs the node's own X25519 key.

- **Each node proves its post-quantum key** before the first secret goes to it, with a probe carrying only a challenge.
  A node that answers wrongly gets nothing, and its source's heartbeat says so.
- **Anchored outside the control plane.** A node enrolled for workload identity (`identity: {issuer}`, confirmed with
  an admin's passkey on the sign-in service) signs its sealing keys with its workload key and leaves that binding at
  the sign-in service, for its tenant. When a source with an identity issuer first pins a node's keys, it checks them
  once against that node's binding in its own tenant, fetched from the sign-in service, never the control plane: a
  match is recorded on the pin for good, and a binding naming other keys refuses the node from then on, until a person
  removes its pin. `fleetlayer secrets put` records that anchor only once the target's receipt is back, so a put the
  control plane refuses anchors nothing. So faking a node's keys takes both the control plane and the sign-in
  service, and pins anchored before elliptic curves fall stay trustworthy after. Every ten minutes, an enrolled node
  also checks each node the fleet lists that it hasn't anchored yet, and pins one it never pinned only when its
  binding names both keys the control plane lists, anchored at once: the control plane's listing alone never pins a node, and a
  pin's keys never change. Such a node reads this node's sealed summaries and session names, and still proves its
  post-quantum key before the first secret goes to it. A node not enrolled yet stays unanchored but still has to prove
  its key; enrol each node to anchor it.
- **A key can't be stripped.** Once a source has pinned a node's post-quantum key, a fleet listing without it counts
  as a changed key and is refused.
- **Back up a node's keys only encrypted.** `~/.config/fleetlayer/node-key` and `node-pq-key` open every secret sealed
  to the node, and `node-sign-key` signs as it (the control plane pins it: a node rebuilt with a new one isn't let in
  until it joins again with a join token, or is enrolled again): a plain backup of the node's home holds them in the clear. Keep them in a password manager (as a fleet
  playbook can, restoring them at 0600 before the node starts) or in an encrypted backup, and leave them out of plain
  ones.
- **Moving a node** (`fleetlayer move node`) seals what it carries, keys included, to a one-off post-quantum key the
  destination makes for that move, inside the SSH session. SSH's own key exchange protects only the move's commands
  and paths: OpenSSH 9.0 and later negotiate the post-quantum `sntrup761x25519` by default, and 9.9 and later
  `mlkem768x25519`; an older server falls back to X25519 for those.
- **What came before stays as it was.** Copies sealed before this, with the X25519 layer alone, open if X25519 falls.
  Rotate the long-lived secrets that crossed before (Claude setup tokens, Codex tokens, 1Password items, cookies).

TLS on rustls (a node's link to the control plane and the clients built on it) offers the hybrid X25519MLKEM768 key
exchange first, and a test fails if that changes; what a server accepts is its own (a reverse proxy in front of the
control plane may still choose X25519 alone). The link between [connected fleets](connected-fleets.md) adds its own
hybrid X25519 and ML-KEM-768 encryption inside TLS, with no classical fallback. Not covered yet: the other TLS stacks
in the fleet, and signatures
(Ed25519 control plane keys, node signatures, WebAuthn). After an elliptic-curve break, forged signatures could take over key
pins, so post-quantum signatures are planned too.

## What's coming

These are being designed or built now. Until each one ships, treat it as a plan, not a promise.

### Short-lived credentials minted per use

Where a service can mint short-lived credentials (a GitHub App's installation tokens, scoped cloud tokens), a broker
holding the root credential will mint one per use instead of delivering a long-lived token.

## What none of this covers

- **Anything an agent can read, it can send.** Scrubbing catches accidents, and network rules narrow where data can
  go, but an allowed host is still a way out (a public gist, a push to a public repository). Short-lived, narrowly
  scoped tokens limit what a leaked one can do.
- **Within one Unix user, sessions trust each other.** Which session used a secret is recorded, but nothing can stop
  one session in a role reading what another in the same role can.
- **The model sees what the agent reads.** A secret printed in a terminal has gone to the model's provider. Treat it
  as exposed, and rotate it.
