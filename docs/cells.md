# Many control planes on one cluster

`fleetlayer-cells` runs many Fleetlayer control planes on one Kubernetes cluster, one **cell** each: a released
`fleetlayer-control` with its SQLite database on a local volume, streamed by [Litestream](https://litestream.io) to its
own place in a bucket. It starts cells only from releases you approved, moves them between nodes, fails them over from a
lost node, and upgrades them in health-checked waves that roll back by themselves. Use it to host control planes for
several teams or customers; one person with one control plane doesn't need it ([The control plane in a
container](guides/control-plane-container.md) is enough). An account service can have cells made for it, on requests
it signs, through the [provisioner](#the-provisioner).

## What it runs

Each cell is a namespace `cell-<name>` holding one pod with three containers, all from one approved release:

- **restore** (`fleetlayer-cells cell-init`): before the server starts, it restores the database from the replica when
  the cell has just moved or failed over, or keeps the volume's copy when it hasn't. From the second start on it refuses
  to start with an empty database, so a replica it can't read stops the cell instead of starting a blank one.
- **litestream**: streams every write to the cell's bucket (a sidecar that starts before the server and stops after it).
- **control**: `fleetlayer-control`, with its admin token, audit key and key log key from the cell's own Secret. Its
  settings require the key log's key, so a cell never starts with a key log anyone could sign for.

When the release has a node image, the cell also runs its **control plane signer**: a second pod (the Deployment `signer`)
running `fleetlayer-node` with the [control plane signer](plane-identity.md) as its only plugin, under its own service account,
on its own volume (`signer-state`), reaching nothing but the control plane's port. It holds the control plane's key, so the
control plane never does. The two meet without anyone enrolling a node by hand:

- `create` writes a one-time join token into the Secret `signer`, and the token's hash into the cell's Secret.
- The settings of both (the signer node's `node.yaml`, naming its one plugin, and the control plane's `control.yaml`)
  are built into the release's tools image and written by each pod's first step at every start, so the release decides
  them: nothing the manager or the provisioner can write does.
- At start, the control plane adds the node `signer` with that join token (`join_at_start` in its settings), valid
  for a day.
- The signer pod's first step (`fleetlayer-cells signer-init`) puts the join token on its volume, where its node
  trades it for a token of its own.
- The control plane takes the control plane ID from the first card the signer sends and pins it (`plane_signer.id: first`).
  Until then the cell counts as healthy and waiting for setup.
- Every cell runs with [summaries and session names sealed](envelopes.md) (`sealed_summaries`, `sealed_names`): its
  nodes seal what they publish to each other, so the cell's database and backups never hold summaries' text or the
  names of the sessions messages go to. A cell's access policy names sessions by node (`*@home`), not one by one.
  The control plane's operator chooses those settings; a customer who doesn't want to rely on them sets
  `summaries: {sealed: true}` and `names: {sealed: true}` in every one of their nodes' node.yaml, so their nodes seal
  whatever the control plane says (a node seals names only to nodes that do too), and, on a
  control plane with several people, only machines with the same owner read them. Their nodes can also mark the control plane
  untrusted (`untrusted: true` under `control:`, the default for addresses under `fleetlayer.cloud`), and then refuse
  what a control plane someone else runs could abuse ([What an untrusted control plane can't make a node
  do](access-control.md#what-an-untrusted-control-plane-cant-make-a-node-do)).
- Every cell also runs with `signed_policy`, `device_chains` and `chain_approvals`: its access policy changes only by
  versions a fleet admin signs ([Signed policy](access-control.md#signed-policy)), each person's devices are on their
  own [device chain](device-chains.md), and a request is approved only by a device on its person's chain, never by a
  token, the dashboard or the operator's command line ([Planes whose approvals come only from
  chains](device-chains.md#control-planes-whose-approvals-come-only-from-chains)).

The signer starts with no keys. The control plane's **setup code** is shown once, and only its hash is kept, in a Secret of its
own (`cell-setup`). `create` makes one with the cell, which works until the control plane is set up. The provisioner makes
none with the cell: the account service asks for one when the owner is ready, and it works for 15 minutes, its expiry
written beside the hash, which the control plane checks. The cell's owner gives it to the phone or Mac app at their
first sign-in (or to `fleetlayer plane root init`),
and the app derives the control plane's recovery key from the fleet key's recovery kit and sends only its public half with the code
(`POST /v1/plane/init`, [Control plane identity](plane-identity.md#a-control-plane-set-up-by-its-owners-app)). The signer makes the
control plane's keys around it, and the app makes the fleet key with the same code. So nobody hosting the cell ever holds the
recovery key. The signer's volume isn't replicated: a cell that loses it loses the control plane's keys, and its owner
replaces them with the recovery key ([Control plane identity](plane-identity.md#what-a-control-plane-has)). The signer pod therefore stays on the node it
first ran on, like any pod on a local volume; a move or failover moves only the control plane's pod.

When the release has a dashboard image (the node image carries `fleetlayer-dashboard`), the cell also runs its own
**dashboard**: a third pod (the Deployment and Service `dashboard`, port 7690), [view-only](dashboard.md#set-it-up),
under its own service account, mounting only its own Secret `dashboard`. It reaches nothing but the control plane's
port, and only `network.ingress_namespaces` reach it, so your ingress routes the cell's dashboard hostname to it as it
does the hooks. Its settings are in its pod spec, the same for every cell on a release, and a cell moved to a release
without a dashboard image loses it. People sign in to it with [browser keys](browser-keys.md): the control plane's owner pairs
each browser from the Fleetlayer app, and no login key is shared.

- The provisioner makes the Secret `dashboard` with a `view` token (`token`) and, when `provisioner.public.dashboard_url`
  is set, the cell's dashboard address (`dashboard-url`). It puts the token's SHA-256 (`view-token-hash`) and the same
  address in `cell-secrets`.
- At start the control plane adds or updates the view token `dashboard` from that hash (`view_token_at_start`) and
  names the dashboard from that address (`dashboard_file`), which the dashboard's origin must match for a browser to
  pair.
- The dashboard reads its token and address from its Secret (`token_file`, `base_url_file`). A cell made with no
  `dashboard_url` gets a dashboard whose every page says sign-in isn't set up yet.
- All of it is written when the cell is made, and never changed after (the provisioner can't change `cell-secrets`): a
  cell made before dashboards had a Secret, or one whose `dashboard` Secret was edited by hand, needs both Secrets
  deleted and the cell made again. `dashboard_url` must be `https://<host>` and nothing else.
- Deleting the token `dashboard` at the control plane only lasts until it restarts, which sets it again: to keep a
  cell's dashboard from reading, remove its `dashboard-url` and restart, or scale the dashboard to nothing.

The manager (`fleetlayer-cells serve`, one replica in `fleetlayer-cells`) watches the `Cell` resources
(`fleetlayer.dev/v1alpha1`, cluster-wide), renders each cell's objects, checks each cell's health every
`health.interval_secs` and records what it did in the Cell's status (`fleetlayer-cells show <name>`).

### Generations: one writer at a time

Every change of where a cell's database lives (a move, a failover, a rollback) starts a new **generation**, which
writes to its own path in the bucket (`g<N>/`) and restores from the generation before it. An upgrade keeps the volume
and its generation's path. The manager records the new generation in the Cell's status (a write Kubernetes refuses if
anything changed the Cell meanwhile) before it changes anything in the cell, and the Deployment runs one pod with the
`Recreate` strategy, so two pods never write to the same path. A failover deletes the old pod at once, without waiting
for its node: if that node comes back, its pod writes only to the old generation's path, which nothing reads any more.

### Failover from a lost node

The manager watches the cluster's nodes every `health.interval_secs`. A node that has been NotReady, or gone from the
cluster, for `failover.after_secs` (120 by default; Kubernetes marks a node NotReady about 40 seconds after it stops
answering) is lost, and the manager fails over every cell whose pod ran there, as `fleetlayer-cells failover` would:
each is restored from its replica on a new volume on a node that's still up. Two guards keep a network partition,
which makes healthy nodes look lost, from moving everything:

- **More than `failover.max_lost_nodes` (1) nodes lost at once:** nothing is failed over by itself. The manager can't
  tell a partition from an outage, so a person decides, with `fleetlayer-cells failover`.
- **At most `failover.max_cells_per_hour` (50)** cells are failed over by the watcher in any hour, and each cell at
  most once an hour from the same node: a cell still on the node it left within the hour after its failover (one that
  failed) waits for a person. A cell that reached another node, and lost that one too, moves again, and counts again
  towards the cap: the cap counts moves, not cells. The watcher writes each failover on the Cell
  (`fleetlayer.dev/auto-failover-at`, the node it left in `fleetlayer.dev/auto-failover-from`, and the hour's moves in
  `fleetlayer.dev/auto-failovers`), so both limits hold across a restart of the manager.

Only nodes with running cells on them count: a suspended cell isn't failed over (it runs nowhere), and an empty node
that has been down for weeks is yours to remove, not a lost node. A suspended cell failed over by hand only moves: its
new volume is restored from the replica when it's resumed, and nothing runs before then.

A failover loses the writes the replica hadn't received yet, and a pod still running on a node that's only cut off
from the cluster (not stopped) keeps answering anyone who can still reach it, writing into a generation nothing reads.
So route clients to cells only through endpoints the cluster manages (an ingress whose backends follow the Service's
ready endpoints, a load balancer that health-checks the node), never to a node directly.

Every lost node, and every time a guard holds, fails the watcher's heartbeat (`heartbeat.nodes_url`), whose message
names the nodes and how many cells are still on them; a watcher that stops failing over shows as a missing heartbeat,
and fails the manager's `/healthz`. `failover.automatic: false` keeps only the alerts.

The volume of an earlier placement is kept for `storage.keep_old_volumes_hours` (24 by default) after the cell is
healthy on its new one, in case the replica missed the last writes.

## What the manager can't do

The manager runs unattended, so the cluster limits it to running approved releases. Two admission policies
(ValidatingAdmissionPolicy, Kubernetes 1.30 or later) and its RBAC rules enforce that:

- **Approved releases only.** A pod in a `cell-*` namespace must match one approved release's containers exactly:
  image digests, commands, arguments, environment, mounts, in that order. A pod labelled as the signer's must match
  the signer's containers instead, run as the service account `signer`, and mount only the signer's volume and
  Secret; the control plane's pod can't mount either. The policy also refuses whatever could change
  what such a pod does or reads: host namespaces, exec probes, `envFrom`, lifecycle hooks, termination messages read
  from files or logs, `subPath`, secret volumes that pick items, its own DNS settings, ephemeral containers, other
  service accounts or a mounted token. The list of releases is the policy's parameters, which only the cluster's
  administrator changes (`fleetlayer-cells policy`).
- **Inside cell namespaces only.** The manager can read Cells and nodes cluster-wide, and act only in the `cell-*`
  namespaces it was given (a RoleBinding that `create` makes). It can't create or delete namespaces, and changes one
  only to put a deleted cell's label on it (`fleetlayer.dev/deleting`, see [Deleting a cell](#deleting-a-cell)). It
  can't write or read Secrets, and can make only ClusterIP Services.
- **No say over where a cell's data goes.** The bucket, its credentials and the encryption key are in the cell's
  Secret, written by `create` with your credentials. The restore step builds Litestream's settings from that Secret's
  files and a fixed template, so a manager can't point a cell's replica at a bucket of its own.
- **No say over what the signer holds or runs.** The signer's settings come from the approved release, its volume
  claim only from the manager's template: the manager can't delete it, and no claim it makes can be cloned from
  another or a snapshot, so the control plane's keys can't be copied into another pod.

What a manager could still do, if someone took it over: stop cells, move them, roll one back to an older generation of
its own replica (losing the writes since), and change cells' NetworkPolicies. Inside the cluster the signer links to
the control plane over plain WebSocket, so a cluster network that isn't encrypted (or one the manager's NetworkPolicies
open up) carries its token in the clear: use a CNI that encrypts traffic between nodes. It can't run other code in a cell, read
a cell's secrets or send its data elsewhere.

## Set it up

You need a Kubernetes cluster of 1.30 or later with a storage class for local volumes (k3s's `local-path` is the
default), an S3-compatible store, and the cells image (`deploy/Dockerfile.cells`: the
`fleetlayer-cells` binary and an unmodified Litestream release). Each release publishes it, signed, as
`ghcr.io/fleetlayer/fleetlayer-cells` for x86-64 and ARM, listed by digest in the release's `IMAGES`
([Releases](releasing.md#container-images)), beside the control plane's image and, from v0.4.30 on,
`ghcr.io/fleetlayer/fleetlayer-node`, which runs each cell's control plane signer and dashboard (one image for both `node:` and
`dashboard:`; leave both out for a release without it).

Make the bucket first (`cells` below): nothing creates it for you. Then write the settings (`cells.yaml`):

```yaml
releases:                       # every release a cell may run, images by digest
  - name: "0.5.0"
    control: ghcr.io/fleetlayer/fleetlayer-control@sha256:…
    tools: ghcr.io/fleetlayer/fleetlayer-cells@sha256:…
    node: ghcr.io/fleetlayer/fleetlayer-node@sha256:…   # optional: the plane signer's image
    dashboard: ghcr.io/fleetlayer/fleetlayer-node@sha256:…   # optional: each cell's view-only dashboard
replica:
  endpoint: https://s3.example.com
  region: us-east-1
  bucket: cells                 # shared: each cell under its own prefix, "{cell}/" by default
  encryption: sse-c             # the default; `none` only for a store that encrypts by itself
  credentials: { kind: static } # or r2, below
storage:
  class: local-path
  size: 2Gi
network:
  ingress_namespaces: [ingress]  # who may reach the cells' ports, besides the manager
  egress:                        # where the cells may connect, besides DNS
    - { cidr: 0.0.0.0/0, except: [10.0.0.0/8], ports: [443] }
health:
  interval_secs: 30
  soak_secs: 120                 # healthy this long before an upgrade counts
  timeout_secs: 300              # or it's rolled back
failover:                        # optional: from a lost node, by itself (below)
  after_secs: 120
  max_lost_nodes: 1
  max_cells_per_hour: 50
heartbeat:                       # optional, Gatus external-endpoint style
  cell_url: https://status.example.com/api/v1/endpoints/cells_{cell}/external?success={success}&error={error}
  manager_url: https://status.example.com/api/v1/endpoints/cells_manager/external?success={success}&error={error}
  provisioner_url: https://status.example.com/api/v1/endpoints/cells_provisioner/external?success={success}&error={error}
  nodes_url: https://status.example.com/api/v1/endpoints/cells_nodes/external?success={success}&error={error}
  token_file: /secrets/heartbeat/token
```

Two settings are about your cluster rather than Fleetlayer:

- `network.ingress_namespaces` names the namespaces your ingress controller runs in: nothing else reaches the cells.
  k3s's own Traefik runs in `kube-system`, so with it that's `[kube-system]`.
- `network.egress` must let the cells reach your S3 store, at its address and port: the example allows HTTPS anywhere
  but a private range, so a store inside the cluster or on your LAN needs a rule of its own (`{ cidr: 10.1.2.3/32,
  ports: [9000] }`). A test store with a self-signed certificate also needs `replica.skip_verify: true`; never use it
  for a real one.

Then install it as the cluster's administrator:

```sh
fleetlayer-cells install --config cells.yaml --image ghcr.io/fleetlayer/fleetlayer-cells@sha256:… | kubectl apply -f -
# only with heartbeat.token_file: the token, in the one Secret the manager's pod mounts
kubectl create secret generic fleetlayer-cells-heartbeat -n fleetlayer-cells --from-file=token=heartbeat-token
```

`install` prints the Cell resource, the manager's rights, both admission policies and their parameters, the settings
and the manager's Deployment, and the provisioner's when the settings have a `provisioner:` section. The manager's health is on port 7700 (`/healthz`): it fails when a cell hasn't been
checked for three intervals.

## Run cells

```sh
fleetlayer-cells create acme --config cells.yaml --release 0.5.0 \
  --replica-key-id-file key-id --replica-secret-file secret --sse-key-file acme.sse-key
fleetlayer-cells list
fleetlayer-cells show acme
```

`create` makes the namespace, the manager's and the provisioner's access to it, the cell's Secrets (a new admin token
audit key and key log key, the control plane's settings, the replica's settings and credentials, and the signer's settings and
join token) and the Cell. With `encryption: sse-c` the replica is
encrypted with a key of the cell's own: `--sse-key-file` reads it, or makes one and writes it there. Keep that file
outside the cluster: deleting the cell deletes the cluster's copy, and without it the replica can't be read. S3 servers
accept SSE-C only over HTTPS.

Each cell's Service has two ports: 7600 for its API, links and pages, and 7601 for [webhooks](events.md) from outside
(GitHub's, Sentry's), on a listener of their own. Only the namespaces in `network.ingress_namespaces` reach either.
Your ingress gives each cell its hostnames and routes them to the cell's `address`, `hooks_address` and
`dashboard_address` (the provisioner's `GET /v1/cells/<name>` gives them), so a sender reaches one cell's hooks and
nothing else of it. The manager assumes no hostname: tell the provisioner your pattern (`public` in its settings) and
its answer gives each cell's `hooks_url` and `dashboard_url` too, for the account service to show the cell's owner.

### HTTPS in each cell

With `tls:` in the settings, each cell serves HTTPS itself, with a certificate whose key only that cell holds
([HTTPS from the control plane itself](tls.md)), and your ingress only passes connections through by name, never
reading them:

```yaml
tls:
  zone: cells.example.com          # each cell is <cell>.cells.example.com, its webhooks <cell>.hooks.cells.example.com
  acme_directory: https://acme-v02.api.letsencrypt.org/directory   # optional (Let's Encrypt)
  entry_point: websecure           # optional: the Traefik entry point on port 443
```

- Every cell's control plane gets its own certificate for `<cell>.<zone>` and `<cell>.hooks.<zone>` with the
  TLS-ALPN-01 check, on ports 7443 and 7444 of its Service, and keeps the key and its ACME account on its own volume
  (`/data/tls`), never in the replicated database. No cell holds a certificate for any other cell's names: there is no
  wildcard certificate.
- `create` adds a Traefik `IngressRouteTCP` named `control` to the cell's namespace, with `tls.passthrough` and one
  `HostSNI` rule per name. A policy of its own (`fleetlayer-cells-routes`) lets a cell's namespace hold only that route,
  for its own names, to its own Service: no other name, no regular expression, no middleware, nothing that ends TLS.
  Outside the cells' namespaces, no route may name the zone. With `tls:`, the ingress namespaces reach only the cells'
  HTTPS ports, not 7600 and 7601.
- Whatever can name a host on the HTTPS entry point can get a certificate for it through Traefik's own resolver, so
  give nobody but the cluster's administrators the right to create any of these (or extend the policy to each one your
  Traefik reads): Traefik's HTTP `IngressRoute` and `IngressRouteTCP` outside the cells' namespaces, a plain `Ingress`
  (with Traefik's Kubernetes Ingress provider on), and Gateway API `HTTPRoute`, `TLSRoute` and `TCPRoute` (with its
  Gateway provider on).
- DNS is yours: three records that send `*.<zone>`, `*.hooks.<zone>` and `*.dash.<zone>` to your ingress, kept out of
  any proxy that ends TLS (on Cloudflare, "DNS only"). A CAA record for the zone naming your CA keeps any other from
  issuing for it.
- `hooks`, `dash`, names people read as the service itself (`www`, `api`, `admin`, `status`…) and names that could
  steer the domain's mail (`mta-sts`, `autoconfig`…) can't be cells' names, and no cell's name has two dashes together
  (no `xn--` lookalikes).
- The provisioner's answer then gives each cell's `api_url` and `hooks_url` from the zone (leave `public.hooks_url`
  out). Let's Encrypt's limits on new certificates and accounts are in [the TLS page](tls.md#lets-encrypts-limits).

### Each cell's storage credentials

Every cell's replica is in the same bucket, under its own prefix (`replica.prefix`, `{cell}/` by default). What keeps
cells out of each other's prefixes is their credentials, `replica.credentials`:

- **`static`** (the default): every cell gets the key you create it with. Each replica is still encrypted with its
  cell's own key, but any cell could list or delete another's. Use it for one team's cells, never for different
  people's.
- **`r2`** (Cloudflare R2): each cell gets temporary credentials limited to its own prefix, made locally from a parent key with
  read and write access to the bucket (`--replica-key-id-file` and `--replica-secret-file` name the parent key). They
  last up to seven days (`ttl_hours`, at most 168) and are renewed when less than `renew_hours` (72) is left, by the
  provisioner or by `fleetlayer-cells renew`. A cell picks up renewed credentials without a restart. Give the parent
  key Object Read & Write on the cells' bucket and nothing else: no Cloudflare API token is needed, since the
  credentials are made locally rather than through Cloudflare's API (whose token reaches every bucket in the account).

```yaml
replica:
  endpoint: https://<account id>.r2.cloudflarestorage.com
  bucket: cells
  credentials: { kind: r2, account_id: <account id> }
```

The pod's AWS SDK reads them through `credential_process = fleetlayer-cells s3-credentials`, which reads the mounted
Secret each time it's asked. The SDK runs that command through `sh -c`, and the image has no shell, so it carries
`fleetlayer-cells` under the name `sh` as well. Under that name it runs that one command and refuses anything else.

| Command | What it does |
| --- | --- |
| `move <cell> --to <node>` | Stops the cell and starts it on the node, restored from its replica. |
| `failover <cell> [--to <node>]` | The same, without waiting for the old pod to stop: for a lost node (the manager does this by itself, [above](#failover-from-a-lost-node), unless a guard holds). |
| `rollback <cell> --yes` | Back to the release before the last upgrade, with the database as it was just before it. It says how old that is first: writes since are lost. |
| `suspend <cell>`, `resume <cell>` | Stops the pod and starts it again, keeping the volume and replica. |
| `delete <cell> --yes` | Deletes the namespace, volume and Secrets, then the Cell, at once, as the cluster's administrator. The replica stays in the bucket, under the cell's prefix. A cell deleted through the provisioner is purged by the purger instead ([Deleting a cell](#deleting-a-cell)). |

## Upgrade

Add the release to `releases:`, apply the policy's new parameters, then the settings, then roll out:

```sh
fleetlayer-cells policy --config cells.yaml | kubectl apply -f -
fleetlayer-cells install --config cells.yaml --image … | kubectl apply -f -
fleetlayer-cells rollout 0.5.1                      # waves 1,10%,50%,100%
fleetlayer-cells rollout 0.5.1 --cell acme --waves 100%
```

Each wave waits until its cells have been healthy for `soak_secs`. A cell that isn't healthy within `timeout_secs` is
rolled back by the manager to its release and database from just before the upgrade, and the rollout stops there; the
cells already upgraded stay upgraded. A failed release is recorded in the cell's status, and the manager doesn't try it
on that cell again until you roll out another.

To retire a release, move every cell off it, then remove it from `releases:` and apply the policy again.

## The provisioner

The manager can't make cells: creating a namespace and writing Secrets are rights it doesn't have. The provisioner
(`fleetlayer-cells provision`) does that on requests signed by an account service, so the account service never holds
the cluster's credentials. It can make a cell's namespace, the cell's two role bindings (to exactly the manager and
itself), its five Secrets and its Cell, and nothing else. It can't delete anything, can't read any Secret but those
five in a cell's namespace, and once a cell is made can change only its storage credentials (when it renews them),
its setup code (when the account service asks for a new one), its suspensions and its deletion. So a stolen
account-service key can stop any customer's cell, but not lose its data within 30 days of the cell's first suspension:
a resume or an undelete undoes it, and every suspension and deletion is in the provisioner's log for the account
service to check against its own. A policy of its own (`fleetlayer-cells-provisioner`) enforces that.

```yaml
provisioner:
  region: eu                  # the region this cluster serves
  release: "0.5.0"            # new cells' release; default the last one listed
  keys:                       # the account service's public keys (Ed25519, base64), more than one while one is replaced
    - { id: cloud-1, public_key: … }
  escrow_recipients: [age1pq…] # each new cell's replica key, sealed to these, in the provisioner's log
  ingress_namespaces: [accounts] # only pods in these namespaces may reach it (a NetworkPolicy)
  max_suspensions_per_hour: 5 # past this, it refuses suspensions for an hour and its heartbeat fails
  key_log_witnesses:          # optional: the witnesses every cell's key log asks to cosign (below)
    - { url: https://witness.example/, key: witness.example+1234abcd+BO… }
  public:                     # optional: where your ingress publishes each cell, {cell} for its name
    hooks_url: https://hooks-{cell}.example.com
    dashboard_url: https://{cell}.dash.example.com
```

The provisioner needs per-cell credentials (`kind: r2`): with `static` it would give every cell the same key, and it
refuses to start unless the settings say `shared_key: true` (one team's cells only).

`fleetlayer-cells new-request-key <file>` makes a key: it writes the seed to the file and prints the public key for
`keys:`. The key cells' credentials are made from goes in the Secret `fleetlayer-cells-provisioner`, as
`access-key-id` and `secret-access-key`:

```sh
kubectl create secret generic fleetlayer-cells-provisioner -n fleetlayer-cells \
  --from-file=access-key-id=key-id --from-file=secret-access-key=secret
```

The provisioner listens on port 7701 (the Service `provisioner`). `/healthz` fails when it hasn't checked credentials
for renewal in three intervals. After each renewal pass it pushes `heartbeat.provisioner_url`, which fails when renewal
failed or when it refused suspensions past its limit in the last hour. Every request it accepts, and what it did, goes into an append-only log on its volume
(`/data/provisioner.jsonl`, the claim `provisioner-log`), each line holding the SHA-256 of the line before, written
before it acts. On node-local storage that volume stays on the node the provisioner first ran on: to choose the node,
add a `nodeSelector` to its Deployment before applying `install`'s output. The chain shows
a changed line only to someone who kept a later line's hash elsewhere: copy the log off the cluster as it grows. A
`create` line carries the new cell's replica key sealed to `escrow_recipients`. The `created` line after it says whether
that key became the cell's (`sse_key_used`); a retry for a cell that already had one keeps the earlier key.

### Requests

Every request carries `Fleetlayer-Signature: keyid=<id>,t=<unix seconds>,n=<nonce>,sig=<base64url>`. The signature is
Ed25519 over these lines, joined by newlines:

```
<t>
<nonce>
<METHOD>
<host[:port], lowercase, as in the Host header>
<path, with any query>
<hex SHA-256 of the body>
```

Every answer is shown by example in `crates/fleetlayer-cells/contract/provisioner/`, one JSON file per request and
outcome, which a test holds to what the provisioner answers: load those in an account service's fake provisioner.

A request more than 300 seconds from the provisioner's clock is refused, and so is a nonce the same key used in the
last ten minutes. `fleetlayer-cells request <method> <url> --key-id <id> --key-file <file> [--body <json>]` sends one,
for trying it out.

| Request | Answer |
| --- | --- |
| `POST /v1/cells` with `{"name", "region", "plane"}` | 202 and the cell's state. No setup code is made yet: ask for one (`setup-code`, below) when the owner is about to set the control plane up. Asking again for the same name and control plane gives the same answer, and finishes a cell an earlier request started; another control plane gives 409, another region 422. |
| `GET /v1/cells/<name>` | 200 with `name`, `state` (`creating`, `ready`, `suspended`, `failed`, or `purging` once the purger has begun on a deleted cell), `phase`, `message` (the manager's words on what went wrong, or null), `healthy`, `address` (the cell's Service, once ready), `hooks_address` (where the ingress sends the cell's webhooks, once ready), `dashboard_address` (its dashboard, once ready, when its release runs one), `api_url` (with `tls`: `https://<cell>.<zone>`, once ready; else null), `hooks_url` and `dashboard_url` (the public addresses from `public` in the settings, or with `tls` the zone's for `hooks_url`, with the same conditions; null when unset), `release`, `updated_at`, `plane_id` (once the owner's app set the control plane up), `waiting_for` (`"owner"` while the control plane's signer waits for it, else null), `plane_root` (the owner made the fleet key), `plane_policy` (the owner signed rules of their own; until then the control plane runs on the built-in rules), `suspended_reasons` (every reason it's suspended for; `operator` when the cluster's operator suspended it with `fleetlayer-cells suspend`), `suspended_at` (when the earliest of the account service's suspensions began, or null) and `purge_at` (the earliest a deleted cell is purged, or null), or 404. The control plane's fields come from the manager's health checks, so they trail by up to one interval. |
| `POST /v1/cells/<name>/setup-code` | 200 `{"setup_code", "expires_at"}`: a setup code that works for 15 minutes (`expires_at`, RFC 3339), replacing any before it. The cell's control plane reads it from its mounted Secret, which Kubernetes updates within about a minute: until then the old code still works and the new one doesn't, so the owner has about 14 minutes. 409 once the control plane is set up (its keys, or its fleet key): its fleet key takes only the code that made its keys. |
| `POST /v1/cells/<name>/suspend` with `{"reason"}` | 200 with the cell's state. No pod runs (the control plane, its signer and its dashboard stop), and the volume, the replica and the signer's keys stay. `reason` is `unpaid`, `owner` or `support`: each is a suspension of its own (`deleted` is the delete's, below). `state` turns `suspended` once the manager has acted, within one health interval. Asking again changes nothing and answers the same. Past `max_suspensions_per_hour` (5) in any hour it answers 429, logs the refusal and fails its heartbeat (`heartbeat.provisioner_url`) at once and for the next hour, since a burst means the account service's key is in the wrong hands. |
| `POST /v1/cells/<name>/resume` with `{"reason"}` | 200 with the cell's state. It lifts that reason's suspension only: the cell starts again, on the same volume and generation, when no reason is left (`ready` once healthy). Lifting a reason the cell doesn't have changes nothing. |
| `DELETE /v1/cells/<name>` with `{"reason"}` | 202 with the cell's state. `reason` is `unpaid` or `owner`. The cell stops at once (the suspension `deleted`, counted against `max_suspensions_per_hour` like any other) and `purge_at` is set: 30 days after the earliest suspension still standing, this one included, and never sooner than a day after the delete. So a cell deleted with no earlier suspension is purged 30 days later, and one suspended as unpaid more than 30 days ago a day later. The request is signed only by the account service's key, so a stolen key buys a visible suspension, never a wipe. The purger then deletes the cell ([Deleting a cell](#deleting-a-cell)). Asking again changes nothing and answers the same. |
| `POST /v1/cells/<name>/undelete` | 200 with the cell's state: the deletion and its suspension are lifted, and the cell starts again unless another reason holds it. 409 once the purge has begun (`state` is `purging`). |

### Deleting a cell

A cell deleted through the provisioner is stopped at once and purged later by the purger (`fleetlayer-cells purge`),
which `install` runs when the settings have a `purger:` section. The purger runs apart from the provisioner, under its own
ServiceAccount, with no Service and a network policy that lets nothing reach it. Its rights are reading Cells, deleting
namespaces and Cells, and listing volumes, and its own policy (`fleetlayer-cells-purger`) narrows them:

- It deletes only a `cell-*` namespace that the manager has labelled for a deletion (`fleetlayer.dev/deleting`, the
  request's time). The manager sets that label from the Cell, and takes it off after an undelete, so a purger gone wrong
  can't reach a live cell's namespace.
- It deletes only a Cell marked deleted that it has already marked as purging.
- It changes a Cell only by adding its own marks and its finalizer, and only a Cell marked deleted.
  `fleetlayer.dev/purge-seen-at` records when it first saw the deletion, `fleetlayer.dev/purge-held` that the deletion
  came in a burst, and `fleetlayer.dev/purging` when the purge began. It never takes one off. The finalizer
  `fleetlayer.dev/purge` goes on only once purging.

The marks belong to the deletion. An undelete takes off the seen and held marks and any `purge-confirmed`, and only an
undelete may, so a later deletion is seen, waited for and counted afresh. A new Cell can't carry any of them. The
manager's own policy keeps a Cell's deletion, suspensions and purge marks as they are, so a manager gone wrong can't
have the purger wipe a live cell. Once a Cell is purging, its suspensions can't change either.

Each pass (every `interval_secs`), the purger first marks every Cell it sees suspended, for any reason, with when it
first saw it so (`fleetlayer.dev/purge-suspended-since`), and takes the mark off once nothing is suspended. The
provisioner must take it off too when it lifts the last suspension, and that's all it may do with it. Then, for each
deleted Cell, the purger:

1. **Sees it.** It tells `notify_url` (a POST with the cell, the reason, `purge_at`) and marks the Cell seen. It
   waits until 30 days after it first saw the cell suspended, and at least a day from when it saw the deletion. The
   provisioner's `purge_at` can only make that later. So the purge runs on the purger's own clocks, never on a time
   the provisioner wrote: a provisioner gone wrong can't bring a purge sooner, and nobody wipes a cell before someone
   has had a day to look. (A delete confirmed on the owner's device will have a clock of its own, from its
   signature.)
2. **Holds a burst for a person.** When more deletions than `max_per_day` (3) have been seen in the last 24 hours, it
   marks every one of them held, in the same pass as it sees the last of them. That's a day before any of them is due,
   so the hold is there when they are. It purges no held cell, and fails its heartbeat, until a person confirms that
   cell (`kubectl annotate cell <name> fleetlayer.dev/purge-confirmed=<your name>`). A billing bug or a stolen key can
   mark many cells at once. Deletions spaced out under the limit aren't stopped, only told to `notify_url`: whoever
   reads it is the check on those.
3. **Begins.** It marks the Cell purging and adds its finalizer, in one change that fails if the Cell changed since it
   read it (an undelete in the same moment), then deletes the Cell. From then on the cell can't be undeleted
   (`state` is `purging`), and the manager leaves it alone.
4. **Deletes the namespace** (the cell's volumes, Secrets and pods), and waits until it's gone. If a PersistentVolume of
   the namespace is left (a storage class with `reclaimPolicy: Retain`), it stops and says so: use `Delete` for the
   cells' storage class. Volume snapshots of a cell, if your cluster takes any, are yours to delete.
5. **Deletes the replica.** At `replica_at` it deletes every object under the cell's prefix, with a key it mints for
   that prefix from the bucket's key (the provisioner's, mounted read-only), then lists again to be sure nothing is
   left. `replica_at` is `keep_replica_days` (7) after the purge began, but never later than 30 days after the earliest
   suspension the purger saw (`purge-suspended-since`). A delete with the account service's key purges when those 30
   days are up, so its replica goes at once. It won't delete a key outside the prefix, or one with a `.` or `..` segment: it stops and says so.
6. **Finishes.** It takes its finalizer off, the Cell is gone, and `GET` answers 404. It tells `notify_url` again.

Everything it decides is in the Cell's annotations, so a restart picks up where it left off. After each pass it pushes
`heartbeat.purger_url`, failing when a purge couldn't go on.

```yaml
purger:
  keep_replica_days: 7        # at most 16: a delete confirmed on the owner's device purges after 14 days
  max_per_day: 3
  interval_secs: 300
  notify_url: https://…       # every deletion seen, purge begun and purge finished
heartbeat:
  purger_url: https://…/api/v1/endpoints/purger/external?success={success}&error={error}
```

Nothing else holds a deleted cell's data, as long as the bucket keeps no versions and no lock (R2 has no versions).
Outside the cluster, its backups stay sealed until their own retention passes, and its audit tiles until theirs.

### The key log's witnesses

Each cell's [key log](access-control.md) can have its checkpoints cosigned by witnesses, as any control plane's can. A cell's
control.yaml is fixed by its release, so the list comes from the provisioner instead: `provisioner.key_log_witnesses`,
each witness's submission prefix and its cosignature key, as control.yaml's `key_log_witnesses` takes them. The
provisioner writes the list into the cell's Secret `plane-settings`, as `witnesses.json`, when it makes the cell, before
its pod starts, and writes it again whenever it differs, at each renewal pass (a failure fails the same heartbeat). The
control plane reads it from `key_log_witnesses_file: /secrets/plane/witnesses.json` in its settings.

- **A change needs a restart.** The control plane reads its witnesses only when it starts, so a running cell takes a new list
  at its next restart (an upgrade, a move, or deleting its pod).
- **A wrong list only weakens.** The control plane's list is never what a client trusts: once nodes check the key log, they'll
  check its checkpoints against the witnesses in their own settings, never against the control plane's, so a list with a witness taken out or a stranger's added can make a checkpoint fail to reach
  the cosignatures nodes want, but can't make one pass. The provisioner and the control plane refuse the same lists, with
  one shared check: a witness whose address isn't a plain http(s) address with a host (no user name, password, query or
  fragment), whose key isn't a cosignature key, or that's listed twice.
- **Witnesses must be reachable.** `network.egress` must let the cells reach each witness's address, or every cell's
  key log stays without cosignatures and reports itself degraded.
- **No witnesses, no file.** Without `key_log_witnesses` a new cell gets no file, and a cell without one has a key log
  with no witnesses. Taking the list away writes an empty one (`[]`) to the cells that had one.

### Listing the key logs with witnesses

A witness cosigns only logs it knows, and witnesses learn logs from lists they read (C2SP's `logs/v0`: each log's
verifier key, its daily allowance of cosignature requests and a contact). Each cell has a key log of its own, so the
provisioner keeps such a list of every cell's log and serves it at `GET /v1/key-logs`, unsigned, since it holds only
public keys. Your witnesses read it and add each log they haven't seen. With litewitness, fetch the list to a file and
run `witnessctl pull-logs -db <db> -source <file>` every few minutes, beside each witness, with a heartbeat that fails
when a pull does: it adds each origin it hasn't seen and never changes one it knows. It reads an `https://` source
itself, and anything else as a file. The provisioner's NetworkPolicy lets in only `ingress_namespaces`, so put the
fetch in one of those, or route `/v1/key-logs` to it.

A list of every cell's log would also be a count of the cells, and its growth a record of when each was made. So the
provisioner makes key log keys ahead of the cells that use them:

- **The list is padded.** It holds at least `floor` keys, always `headroom` unused ones, and grows only by whole
  blocks of `block`, when the unused keys fall below `headroom` plus a random part of a block, drawn again after each
  growth. Once the cells pass the floor, someone who reads the list now and then learns roughly how many keys are in
  use from its size and from when it grew: to within a block, and less exactly than that at each growth.
- **It says nothing else.** Each key is named only by its log's origin, `fleetlayer-keys-v2/` and 16 hex digits of its
  key's SHA-256, never by a cell or a plane. Keys are sorted by origin and never taken off, not even when a cell is
  deleted.
- **A new cell takes a listed key.** It prefers one listed for at least `settle_secs`, so the witnesses have read it
  by the time the cell's control plane asks them for a cosignature. Until the cell's Secret holds it, the key is marked
  for that cell, so a retried create gets the same one.
- **A key is checked unused first.** Each of `key_log_witnesses` is asked to cosign the key's empty tree, and its
  cosignature is checked against its key. A witness that already holds a bigger tree for it shows the key was used
  outside any cell, so the unused keys' secrets have leaked: the provisioner then drops every unused key, including
  one a create in flight was about to write (that create is refused, and the account service retries it), makes new
  ones and fails its heartbeat for a day. A second used key within a day of a burn means the
  leak goes on (most likely the provisioner's volume): the pool is frozen, and no cell that needs a pooled key is
  made until someone deals with the leak and runs `fleetlayer-cells key-log-pool-unfreeze` where the provisioner runs.
  The pool then starts a fresh set of keys. The heartbeat fails while it's frozen. A burn can still land between a
  create's last check and its write: the next renewal pass finds the cell holding a burnt key and fails the heartbeat,
  naming the cell, until its log key is replaced. With `key_log_pool` set, every witness's address is `https://`
  (or on loopback): a witness's answer about a log's size isn't signed. A witness that doesn't know a key listed `settle_secs`
  ago fails the create instead of counting it as unused, since that may be a wrong address. A cell whose Secret
  already exists keeps its key, and is never checked again.

The unused keys' secrets are kept in `key-log-pool.json` on the provisioner's volume, beside its log, readable only by
the provisioner. Guard that volume as you guard the cells' Secrets, and back the file up with it: once keys were made (the
`key-log-pool.made` file beside it, never removed, and the provisioner's log say so), the provisioner refuses to start
without the file rather than begin a new, shorter list.

```yaml
provisioner:
  key_log_pool:
    contact: security@example.com  # one line, for the witnesses' operators
    floor: 1000                    # the fewest keys listed (default 1000)
    block: 100                     # the list grows by this many (default 100)
    headroom: 100                  # unused keys kept ready (default 100)
    settle_secs: 3600              # how long a key is listed before a cell gets it (default 3600)
    qpd: 1440                      # each log's daily cosignature requests (default 1440: one a minute)
```

Without `key_log_pool`, each cell's key is made with the cell and no list is served. Only witnesses you run read the
list for now: a witness run by someone else would see which logs ask for cosignatures, and so how many cells are in
use.

### Support access windows

Off until it's turned on, and not to be turned on yet: whether support staff may read a customer's control plane at all, and
what they may read, is still being decided. A hosted control plane's support staff read its metadata only in a window one of its
owners approved on their phone. Every read goes into the control plane's audit log, and staff can never change anything.

- **Who may ask.** Each staff member has their own Ed25519 key, on their own machine, and a certificate for it from the
  support CA, which lasts at most 30 days. An AI agent working for them has a certificate of its own, marked as one.
  The control plane believes a CA only once an owner's device approved it: `support.ca` in the control plane's settings only proposes
  one, and a different CA later needs a new approval. Revoked keys (`support.revoked`) stay revoked even if they're
  taken off the list.
- **Asking.** The staff member signs an ask with their key: this control plane, a ticket, a reason, and up to 60 minutes. The
  support service relays it through the provisioner. The control plane checks the certificate and the ask, then files an
  approval that only an owner's device can approve. Approving or refusing with a token never counts, the admin
  token included. The prompt shows the staff member's name, their key's fingerprint, the minutes, the ticket and what a
  window can read, and shows the reason as the staff member's own words. One window can be open or waiting per control plane.
- **The window** opens when an owner approves it and lasts the minutes asked, never past the certificate. An owner can
  close it early, and so can the staff member (signed) or the support service (unsigned, recorded as such).
- **Reading.** Each read is signed by the staff key for that window, that request and that moment, with a nonce that
  works once, and is rate-limited. A window can read the control plane's nodes, the sessions' states and times, the people and
  their roles, approvals and health. It can never read messages, events, summaries, files, secrets, tokens or keys.
  Only the `/v1/support/read/` routes take a staff signature, so no other route can be reached with one.
- **What it doesn't limit.** A window limits support staff and the provider's own tools, which reach a control plane only
  through it. It doesn't protect a control plane from the provider that runs the cluster, who can read a cell's volume
  directly: against the provider, the audit log only shows what happened. A window is approved only by a decision
  an owner's device signs, and on a hosted control plane (`chain_approvals`) that device must be on the owner's own
  [device chain](device-chains.md), so the provider's tools can't approve one; today that's the command line's
  `fleetlayer plane chain approve`, until the apps can sign these decisions.

The control plane's side:

| Request | Who | Answer |
|---|---|---|
| `POST /v1/support/windows` `{certificate, ask}` | the provisioner (relay token) | 202 and the window, or 400, 403, 409 with the window already there, or 503 while the CA waits for an owner |
| `GET /v1/support/windows/<id>` | the provisioner, or the staff member's signature | the window |
| `POST /v1/support/windows/<id>/close` `{close}` or `{}` | the provisioner | the window, closed |
| `GET /v1/support/windows` | an owner (admin, read or approve token, or an admin's device) | every window, newest first |
| `DELETE /v1/support/windows/<id>` | an owner | the window, closed |
| `GET /v1/support/read/<what>` | the staff member's signature, in an open window | `nodes`, `sessions`, `people`, `approvals` or `health` |

A window's `decides` field is one of two fixed phrases ("an owner of the control plane, in the Fleetlayer app on their phone",
or "nobody who decides it has a device that can approve yet"). Staff see it, so it never names an owner. The provisioner's
requests and answers are in `crates/fleetlayer-cells/contract/provisioner/` (`support-window-*`).

The provisioner's side is the same requests under `/v1/cells/<name>/support-windows`, signed like every other request
to it: an ask (`POST`), the list (`GET`, the windows asked through this provisioner, newest first, as the control plane has each
now), one window (`GET …/<id>`) and a close (`POST …/<id>/close`). It checks that an ask names this cell and its control plane,
then relays it with the cell's relay token. The settings, off by default:

```yaml
provisioner:
  support:
    windows: true
    ca: <the support CA's public key, base64url>   # proposed to each control plane: trusted once one of its owners approves it
    revoked: ["SHA256:…"]                          # staff key fingerprints, refused by every control plane from then on
```

Once support windows are on, the provisioner gives each cell two Secrets. `support-relay` holds the cell's relay token
and no pod mounts it. `plane-settings` (shared with the key log's witnesses) holds the control plane's settings file, `support.json`: the three settings above and the relay
token's hash. The provisioner writes the file again whenever it differs, at each renewal pass and before each request it
relays. The control plane reads it at each use (`support: { file: /secrets/plane/support.json }` in its settings), so a
revoked key counts on every control plane within one renewal interval, with no restart. A cell without the file has support
windows off. A self-hosted control plane can set the same fields itself, under `support:` in its settings, with no file and no
relay.

## Testing it

`scripts/cells-policy-test` checks the admission policies against a real API server (k3s in Docker): the rendered pod
is admitted, every changed version of it is refused, and neither the manager's account nor the provisioner's can act
outside its rights. `scripts/cells-e2e` runs cells end to end on a two-node k3s with an S3 server over TLS, in one
shared bucket. It creates a cell, then a second one through the provisioner with signed requests (also checking what it
refuses), then moves the first, upgrades it twice (the second time to a release that never gets healthy, rolled back),
fails it over from a stopped node and deletes both. After each step it checks that the rows written before it are still
there.

`scripts/cells-r2-check` checks the `r2` credentials against a real R2 bucket. It mints credentials for two cells, then
checks that each can write, read, list and delete under its own prefix, and gets 403 under the other's prefix, under a
prefix that only starts like its own, and when listing the bucket. Run it with a parent key that can do nothing but
read and write that one bucket.
