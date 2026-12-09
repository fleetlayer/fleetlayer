# OpenBao with Fleetlayer

[OpenBao](https://openbao.org) keeps secrets in one place, gives each reader exactly the paths its policy allows, and
records every read. With Fleetlayer, an agent's machine reads from it with **no OpenBao token stored anywhere on it**.
Each run, the node proves who it is to Fleetlayer's sign-in service, gets a token that lasts a few minutes, and logs in
to OpenBao with it. OpenBao's audit log names the node on every read.

```sh
GITHUB_TOKEN=bao://secret/agents/github#token fleetlayer secrets run -- gh api user
```

## How it works

1. **The node's key.** Each node has an Ed25519 key of its own (`~/.config/fleetlayer/node-sign-key`, mode 0600). Once
   an admin confirms it with their passkey, the sign-in service trusts it. The control plane never carries the key or
   the node's requests, so taking over the control plane doesn't let anyone act as a node to OpenBao.
2. **A token per run.** For a run with `bao://` references, the node signs a request to the sign-in service. The
   request is fresh for a minute and never reused. The sign-in service checks it against the confirmed key, asks the
   control plane only whether it says no (the node was removed, or the policy refuses it), and signs a token:
   - `typ: workload+jwt`, with keys of its own, published at `/workload/jwks` (never the keys that sign people's ID
     tokens);
   - `aud: openbao-workload`, which no people client may be named;
   - `sub: <tenant ID>/node/<node>`, plus `token_use: workload`, `fleetlayer_tenant` and `fleetlayer_node` (no
     owner claim yet: only the control plane knows a node's owner, and a role must never trust the control plane's word);
   - lasting five minutes by default.
3. **OpenBao checks it.** The JWT auth method trusts only those keys. The node's role binds that exact subject,
   audience and `token_use`, and its policy says what the node may read.
4. **The values** come back to `fleetlayer secrets run` over the node's own socket. The node wipes the tokens and
   the answers' text from its memory when it's done with them; that's best effort, since the HTTP client's own
   buffers are out of its reach. They're scrubbed from the command's
   output, and redacted from everything the node sends for a day. That redaction list is kept in memory only, so a node
   restart forgets it. Nothing is cached: the next run logs in again.

## Set it up

### 1. The sign-in service

Add the audience to its config (`docs/plugins/signin.md`) and restart it:

```yaml
workload:
  trusted_proxies: 1         # behind a reverse proxy; leave it out when clients connect straight to it
  audiences:
    - name: openbao-workload
      lifetime: 300          # seconds, 30 to 900
```

It makes its workload keys in its folder (`workload/keys/`, rotated every 90 days like the ID-token keys) and serves
`/workload/jwks`. An audience with the same name as one of its clients is refused at start.

Then tell it who administers your fleet's machine identity. Confirming a node's key, stopping trusting one, and
approving an ask-each-time read need someone on the sign-in service's own list, who must also be an admin of the
fleet in Fleetlayer. The list starts empty, and `/healthz` says so until you add the first admin. On the sign-in
service's machine:

```sh
fleetlayer-signin admins add --dir <its folder> --tenant <tenant ID> --person <your person ID>
```

Running it again for someone already listed changes nothing and exits 0. Add people after they've joined: someone
listed before they register gets their first passkey held, and you approve it with `fleetlayer-signin passkeys approve
--dir <its folder> --person <their person ID>`. If you manage the machine with configuration
management, list them in the sign-in config instead; they're on the list for as long as they're in the file, and
taking them out of it takes them off:

```yaml
workload:
  audiences: [...]
  admins:
    - {tenant: <tenant ID>, person: <your person ID>}
```

After that, a listed admin adds others on the sign-in service's `/workload/admins` page with their passkey (each must
be an admin of the fleet too). `fleetlayer-signin admins list` (`--json` for scripts) shows the ones added there and on
the command line; the page shows the config's too, which only the config removes. Someone must always be left: the
last admin can't be taken off.

### 2. Each node

In `node.yaml`:

```yaml
identity:
  issuer: https://signin.example.com
  # put_secrets_from: [p_…]    # people besides its owner whose devices may put secrets on it (credentials.md)
openbao:
  address: https://openbao.example.com
  # mount: fleetlayer          # the JWT auth method's path
  # role: agents               # default: the node's name
  # audience: openbao-workload
```

Then, on the node:

```sh
fleetlayer identity enrol     # asks at once and prints a link for an admin (the node also asks by itself)
fleetlayer identity status    # the key's fingerprint, to compare, and its owner once confirmed
```

An admin opens the link, signs in with their passkey, checks the fingerprint matches `fleetlayer identity status` on
the node and the owner is right (the person whose machine it is, a team, or nobody for the admins' own), and confirms
it for their fleet. Set the owner first (`fleetlayer admin node owner <node> <person>`) when it's someone else's machine: the page shows
what the control plane says, and confirming records exactly that. The passkey must be the sign-in service's own, used after the node asked
and within the last ten minutes: a sign-in through Google or another provider doesn't count. The control plane must
know the node (it's enrolled there), or confirming is refused.

- **A new key, or a node set up again,** needs confirming again, and the page says it replaces the old key. One node
  name has one trusted key per fleet, and one key belongs to one node.
- **A node enrolled again at the control plane, removed and added, or recreated with a join token,** loses its trusted
  key the next time it asks for a token, and needs a new confirmation. A removed node's key is dropped the same way.
  Rotating its token (`fleetlayer admin node rotate-token`) keeps it ([Machines you delete and
  recreate](recreated-machines.md#openbao-and-other-workload-identity)).
- **`fleetlayer move`** carries the key, so a moved node needs nothing.
- **To stop trusting a key,** an admin opens `/workload/nodes` on the sign-in service and stops trusting it there.

### 3. OpenBao

On a machine with the `fleetlayer` command, print the commands for a node and run them as an OpenBao admin:

```sh
fleetlayer secrets openbao-config --node agents --tenant-id <tenant ID> \
  --issuer https://signin.example.com --read 'agents/*' --cidr 10.0.0.37/32
```

`--tenant-id` is the tenant's ID, which the sign-in service's confirmation names and never changes (unlike its name).
The output (the role as a JSON body, since its claim maps can't be given as `key=value`):

```sh
bao auth enable -path=fleetlayer jwt 2>/dev/null || true
bao write auth/fleetlayer/config jwks_url='https://signin.example.com/workload/jwks' bound_issuer='https://signin.example.com'

bao policy write fleetlayer-agents - <<'EOF'
path "secret/data/agents/*" { capabilities = ["read"] }
path "secret/metadata/agents/*" { capabilities = ["read", "list"] }
EOF

bao write auth/fleetlayer/role/agents - <<'EOF'
{
  "role_type": "jwt",
  "user_claim": "sub",
  "bound_subject": "<tenant ID>/node/agents",
  "bound_audiences": ["openbao-workload"],
  "bound_claims": {"token_use": "workload", "fleetlayer_tenant": "<tenant ID>", "fleetlayer_node": "agents"},
  "claim_mappings": {"fleetlayer_node": "node", "fleetlayer_tenant": "tenant"},
  "token_policies": ["fleetlayer-agents"],
  "token_no_default_policy": true,
  "token_type": "batch",
  "token_ttl": "5m",
  "token_max_ttl": "5m",
  "token_bound_cidrs": ["10.0.0.37/32"]
}
EOF
```

- **One role and policy per node,** so each node's reads are its own, and OpenBao's audit log shows `metadata.node` on
  each one.
- **Bind the node, never the audience or tenant alone.** Every token for `openbao-workload` names the node it was
  given to, from the key an admin confirmed, never from what the node asks. A role bound only on the audience or the
  tenant lets any node with a token log in. On a control plane with several people, member machines get no workload token
  unless a rule names the audience ([access control](../access-control.md#what-an-agent-reaches-under-default-allow)),
  but the role's own binding is what keeps one person's machine out of another's secrets: the control plane's policy only
  decides whether a node gets a token at all, so a control plane that's wrong or hostile can at most have a token minted for a
  node, never for another node's identity, and the role bound on `fleetlayer_node` is what limits it.
- **Bind the tenant's ID, never its slug.** Don't write policies or templates on `fleetlayer_tenant_slug`: a slug can
  change, and it's in the token only to read.
- **`--read '*'`** gives a node everything on the plain KV mount.
- **Ask-each-time items** (secrets the person approves for each run) live on a KV mount of their own, `secret-ask/` by
  default (`--ask-kv`). No plain policy names that mount, so no node token reads or lists them. A deny beside a broad
  grant in the same policy wouldn't hold: within one OpenBao policy only the most specific path pattern applies.
  `--ask <path>` prints each item's own policy and role (below).
- **`--cidr`** sets `token_bound_cidrs`, so a token works only from the node's address. Without it,
  `openbao-config` warns.
- **In OpenBao's audit device,** leave `jwt` out of `audit_non_hmac_request_keys`, so tokens are never written in the
  clear.

`scripts/test-openbao-config` in Fleetlayer's repository applies these commands to a throwaway `bao server -dev` and
checks what they allow, with OpenBao fetching keys from a JWKS as it would the sign-in service's (Fleetlayer's CI
runs it on every push):
- the node's token reads its own secrets;
- it can't read or list ask-each-time items;
- a login fails when any one binding is off: a people ID token, the audience, `token_use`, the tenant or node claim
  with the right subject, the subject, or an address outside `--cidr`.

## Ask-each-time items

Some secrets should be read only when the person says yes, run by run: a production database password, a payment
provider's key. Put them on the ask mount, and print a role for each with `--ask`:

```sh
bao kv put -mount=secret-ask agents/stripe token=...
fleetlayer secrets openbao-config --node agents --tenant-id <tenant ID> --issuer https://signin.example.com \
  --cidr 10.0.0.37/32 --ask agents/stripe
```

An agent reads one like any other, with a reason:

```sh
STRIPE_KEY=bao://secret-ask/agents/stripe#token fleetlayer secrets run --why "refund order 1234" -- ./refund.sh
```

1. The node files a request for the run with the control plane: the paths, the reason, the command and the folder,
   with a fresh nonce. It's strong (Touch ID or Face ID on an approver device, or the person's passkey; never a token
   or the operator CLI), held once, and its text is Fleetlayer's, built from those fields and the fleet's tenant ID (so
   a device's signature on it holds for that fleet's node only): the reason and the folder
   as quoted strings and the command as a list of its arguments, so the person sees exactly what runs. A run whose
   reason, command or folder holds a line break, a control character or a character that doesn't show (a
   right-to-left override, a zero-width space) is refused before anything is filed.
2. The person approves it on their phone, their Mac or the dashboard; the run waits (`--wait`, ten minutes by
   default).
3. The node asks the sign-in service for a token naming the approved paths. The sign-in service checks the person's
   yes itself, never on the control plane's word:
   - it rebuilds the request's text from what the node signed and compares it with the request the control plane
     holds;
   - the yes must be a device signature over exactly that request, by a key the sign-in service pinned when its
     person compared the device's fingerprints on the sign-in service's own page, or the person's passkey on the
     sign-in service's confirmation page, which names the fleet and recorded exactly what it showed (a passkey
     confirms that and only that: if the request reads differently by the time the passkey is in, nothing is
     confirmed, and a request that names a device's key without enrolling one isn't shown at all);
   - the person who said yes is an admin of the fleet;
   - the yes is recent: a passkey within five minutes; a device's decision on a request made within the last fifteen
     minutes (the time the device signed) and, by the control plane's record, decided within the last five. That
     record is the control plane's word, so it only narrows the window: what stops a replay is the node's own nonce
     and the one token per approval;
   - each approval makes one token, ever (the sign-in service keeps the used ones on disk), which lasts 30 seconds and
     names only those paths (`fleetlayer_approved`).
4. With it, the node logs in to each item's own role (`<node>-ask-<path>`), which binds `fleetlayer_approved` to the
   item, and reads it once. Its token lasts a minute, reads once, and only the current version (`denied_parameters`
   on `version`, so a `?version=` reference to an ask item is refused).

What an approval allows: this node may read those paths for 30 seconds, not exactly once. OpenBao doesn't check a
token's `jti`, so the approved token can log in again until it expires, and each login reads once. Approver devices
enrolled before the sign-in service had `workload:` set aren't pinned there: approve with your passkey, or enrol the
device again.

The reason, the command and the folder are kept with the approval, where the fleet's admins and its audit see them.
Never put a secret on the command line of a run that reads ask-each-time items: pass it in the environment, as a
`bao://` reference.

## Reading

`bao://<mount>/<path>#<field>` reads one field of a KV v2 secret: `bao://secret/agents/github#token` reads
`secret/data/agents/github` and takes `token`. To pin an older version, put `?version=N` before the `#`. References
work wherever `fleetlayer secrets run` takes one: in the environment, and in `--env-file` lines.

What goes wrong, and what the error says:

- **The node's key isn't confirmed:** it waits on the sign-in service's `/workload/confirm`, with every other node
  waiting: have an admin confirm it there.
- **OpenBao refused the login:** the role doesn't bind this node's token (its subject, audience or `token_use`).
  `fleetlayer secrets openbao-config` prints a matching role.
- **Permission denied on a path:** the role's policy doesn't grant it.
- **The control plane is down:** nodes can't get new OpenBao tokens. The sign-in service asks it each time whether the
  node is still enrolled and allowed, and fails closed, so a removed node or a policy deny takes effect at once. Try
  again once it's back.

## What it protects against, and what it doesn't

- **The control plane taken over:** it can refuse tokens, but it can't make one. Tokens need the node's own key,
  which the sign-in service trusts only after a person's passkey confirmation.
  - Who may confirm a key or approve an ask-each-time read is the sign-in service's own list, and Fleetlayer must call
    them an admin too: a control plane that's taken over can take that right from someone, never give it. It can
    still change who may sign in to what (that's its job), but not who vouches for a node. The list is checked for
    whoever signed in with the sign-in service's own passkey, and for the fleet by its exact ID: an answer about
    another person, or a membership that names another fleet's ID as its slug, counts for nothing. Nor can it get a
    passkey in: one an invite adds to someone the sign-in service knew, or to a listed admin, confirms nothing until
    the operator approves it on the sign-in machine (`fleetlayer-signin passkeys approve`).
- **An agent on the node:** the node's key is readable by every process of the node's Unix user (the node is the trust
  boundary, as for its control-plane token). An agent there can ask for tokens as the node and read what the node's
  policy allows. With the key copied elsewhere, it could keep doing so until the key stops being trusted.
  `token_bound_cidrs` limits where the tokens work. Give agents that read outside data their own Unix user and node,
  with a narrow policy.
- **A token copied in transit:** it lasts five minutes (at most fifteen) and works only from the node's address with
  `--cidr`.
- **A people ID token:** it can't log in, since its audience is the client's name and it has no `token_use`. An
  audience may not be a client's name.

## People signing in to OpenBao

People can sign in to OpenBao's web UI and `bao login -method=oidc` through the same sign-in service, with their
passkey. Give it a client named `openbao` (a people client, separate from the workload audience) with OpenBao's
redirect URIs, and point OpenBao's OIDC method at the sign-in service with `groups_claim: groups`. That's
[Single sign-on](../sso.md)'s ordinary setup.
