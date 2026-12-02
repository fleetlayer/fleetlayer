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
   - `sub: <tenant ID>/node/<node>`, plus `token_use: workload`, `fleetlayer_tenant` and `fleetlayer_node`;
   - lasting five minutes by default.
3. **OpenBao checks it.** The JWT auth method trusts only those keys. The node's role binds that exact subject,
   audience and `token_use`, and its policy says what the node may read.
4. **The values** come back to `fleetlayer secrets run` over the node's own socket. They're scrubbed from the command's
   output, and redacted from everything the node sends for a day. That redaction list is kept in memory only, so a node
   restart forgets it. Nothing is cached: the next run logs in again.

## Set it up

### 1. The sign-in service

Add the audience to its config (`docs/plugins/signin.md`) and restart it:

```yaml
workload:
  audiences:
    - name: openbao-workload
      lifetime: 300          # seconds, 30 to 900
```

It makes its workload keys in its folder (`workload/keys/`, rotated every 90 days like the ID-token keys) and serves
`/workload/jwks`. An audience with the same name as one of its clients is refused at start.

### 2. Each node

In `node.yaml`:

```yaml
identity:
  issuer: https://signin.example.com
openbao:
  address: https://openbao.example.com
  # mount: fleetlayer          # the JWT auth method's path
  # role: agents               # default: the node's name
  # audience: openbao-workload
```

Then, on the node:

```sh
fleetlayer identity enrol     # prints a link for an admin
fleetlayer identity status    # the key's fingerprint, to compare
```

An admin opens the link, signs in with their passkey (used within the last ten minutes), checks the fingerprint matches
`fleetlayer identity status` on the node, and confirms it for their fleet. The control plane must know the node (it's
enrolled there), or confirming is refused.

- **A new key, or a node set up again,** needs confirming again, and the page says it replaces the old key. One node
  name has one trusted key per fleet.
- **`fleetlayer move`** carries the key, so a moved node needs nothing.

### 3. OpenBao

On a machine with the `fleetlayer` command, print the commands for a node and run them as an OpenBao admin:

```sh
fleetlayer secrets openbao-config --node agents --tenant-id <tenant ID> \
  --issuer https://signin.example.com --read 'agents/*' --cidr 10.0.0.37/32
```

`--tenant-id` is the tenant's ID, which the sign-in service's confirmation names and never changes (unlike its name).
The output:

```sh
bao auth enable -path=fleetlayer jwt 2>/dev/null || true
bao write auth/fleetlayer/config jwks_url=https://signin.example.com/workload/jwks bound_issuer=https://signin.example.com

bao policy write fleetlayer-agents - <<'EOF'
path "secret/data/agents/*" { capabilities = ["read"] }
path "secret/metadata/agents/*" { capabilities = ["read", "list"] }
path "secret/data/+/ask/*" { capabilities = ["deny"] }
EOF

bao write auth/fleetlayer/role/agents \
  role_type=jwt user_claim=sub \
  bound_subject=<tenant ID>/node/agents \
  bound_audiences=openbao-workload \
  bound_claims='{"token_use":"workload","fleetlayer_tenant":"<tenant ID>","fleetlayer_node":"agents"}' \
  claim_mappings='{"fleetlayer_node":"node","fleetlayer_tenant":"tenant"}' \
  token_policies=fleetlayer-agents token_no_default_policy=true \
  token_type=batch token_ttl=5m token_max_ttl=5m \
  token_bound_cidrs=10.0.0.37/32
```

- **One role and policy per node,** so each node's reads are its own, and OpenBao's audit log shows
  `metadata.node` on each one.
- **`--read '*'`** gives a node everything except other nodes' ask-each-time items. Every policy it prints denies
  `<kv>/data/+/ask/*`, however broad. Keep agents that read outside data (an email triager, a public-facing worker) on
  narrow paths.
- **`--cidr`** sets `token_bound_cidrs`, so even a stolen token works only from the node's address.
- **In OpenBao's audit device,** leave `jwt` out of `audit_non_hmac_request_keys`, so tokens are never written in the
  clear.

## Reading

`bao://<mount>/<path>#<field>` reads one field of a KV v2 secret: `bao://secret/agents/github#token` reads
`secret/data/agents/github` and takes `token`. To pin an older version, put `?version=N` before the `#`. References
work wherever `fleetlayer secrets run` takes one: in the environment, and in `--env-file` lines.

What goes wrong, and what the error says:

- **The node's key isn't confirmed:** run `fleetlayer identity enrol` and have an admin confirm it.
- **OpenBao refused the login:** the role doesn't bind this node's token (its subject, audience or `token_use`).
  `fleetlayer secrets openbao-config` prints a matching role.
- **Permission denied on a path:** the role's policy doesn't grant it.
- **The sign-in service can't reach the control plane:** no token is made (it fails closed), so try again once the
  control plane is back.

## People signing in to OpenBao

People can sign in to OpenBao's web UI and `bao login -method=oidc` through the same sign-in service, with their
passkey. Give it a client named `openbao` (a people client, separate from the workload audience) with OpenBao's
redirect URIs, and point OpenBao's OIDC method at the sign-in service with `groups_claim: groups`. That's
[Single sign-on](../sso.md)'s ordinary setup.
