# Many control planes on one cluster

`fleetlayer-cells` runs many Fleetlayer control planes on one Kubernetes cluster, one **cell** each: a released
`fleetlayer-control` with its SQLite database on a local volume, streamed by [Litestream](https://litestream.io) to a
bucket of its own. It starts cells only from releases you approved, moves them between nodes, fails them over from a
lost node, and upgrades them in health-checked waves that roll back by themselves. Use it to host control planes for
several teams or customers; one person with one control plane doesn't need it ([The control plane in a
container](guides/control-plane-container.md) is enough).

## What it runs

Each cell is a namespace `cell-<name>` holding one pod with three containers, all from one approved release:

- **restore** (`fleetlayer-cells cell-init`): before the server starts, it restores the database from the replica when
  the cell has just moved or failed over, or keeps the volume's copy when it hasn't. From the second start on it refuses
  to start with an empty database, so a replica it can't read stops the cell instead of starting a blank one.
- **litestream**: streams every write to the cell's bucket (a sidecar that starts before the server and stops after it).
- **control**: `fleetlayer-control`, with its admin token and audit key from the cell's own Secret.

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

The volume of an earlier placement is kept for `storage.keep_old_volumes_hours` (24 by default) after the cell is
healthy on its new one, in case the replica missed the last writes.

## What the manager can't do

The manager runs unattended, so the cluster limits it to running approved releases. Two admission policies
(ValidatingAdmissionPolicy, Kubernetes 1.30 or later) and its RBAC rules enforce that:

- **Approved releases only.** A pod in a `cell-*` namespace must match one approved release's containers exactly:
  image digests, commands, arguments, environment, mounts, in that order. The policy also refuses whatever could change
  what such a pod does or reads: host namespaces, exec probes, `envFrom`, lifecycle hooks, termination messages read
  from files or logs, `subPath`, secret volumes that pick items, its own DNS settings, ephemeral containers, other
  service accounts or a mounted token. The list of releases is the policy's parameters, which only the cluster's
  administrator changes (`fleetlayer-cells policy`).
- **Inside cell namespaces only.** The manager can read Cells and nodes cluster-wide, and act only in the `cell-*`
  namespaces it was given (a RoleBinding that `create` makes). It can't create, change or delete namespaces or
  Secrets, can't read Secrets, and can make only ClusterIP Services.
- **No say over where a cell's data goes.** The bucket, its credentials and the encryption key are in the cell's
  Secret, written by `create` with your credentials. The restore step builds Litestream's settings from that Secret's
  files and a fixed template, so a manager can't point a cell's replica at a bucket of its own.

What a manager could still do, if someone took it over: stop cells, move them, roll one back to an older generation of
its own replica (losing the writes since), and change cells' NetworkPolicies. It can't run other code in a cell, read
a cell's secrets or send its data elsewhere.

## Set it up

You need a Kubernetes cluster of 1.30 or later with a storage class for local volumes (k3s's `local-path` is the
default), an S3-compatible store with one bucket per cell, and the cells image (`deploy/Dockerfile.cells`: the
`fleetlayer-cells` binary and an unmodified Litestream release). Each release publishes it, signed, as
`ghcr.io/fleetlayer/fleetlayer-cells` for x86-64 and ARM, listed by digest in the release's `IMAGES`
([Releases](releasing.md#container-images)).

Write the settings (`cells.yaml`):

```yaml
releases:                       # every release a cell may run, images by digest
  - name: "0.5.0"
    control: ghcr.io/fleetlayer/fleetlayer-control@sha256:…
    tools: ghcr.io/fleetlayer/fleetlayer-cells@sha256:…
replica:
  endpoint: https://s3.example.com
  region: us-east-1
  bucket: "cells-{cell}"        # one bucket per cell
  encryption: sse-c             # the default; `none` only for a store that encrypts by itself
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
heartbeat:                       # optional, Gatus external-endpoint style
  cell_url: https://status.example.com/api/v1/endpoints/cells_{cell}/external?success={success}&error={error}
  manager_url: https://status.example.com/api/v1/endpoints/cells_manager/external?success={success}&error={error}
  token_file: /secrets/heartbeat/token
```

Then install it as the cluster's administrator:

```sh
fleetlayer-cells install --config cells.yaml --image ghcr.io/fleetlayer/fleetlayer-cells@sha256:… | kubectl apply -f -
# only with heartbeat.token_file: the token, in the one Secret the manager's pod mounts
kubectl create secret generic fleetlayer-cells-heartbeat -n fleetlayer-cells --from-file=token=heartbeat-token
```

`install` prints the Cell resource, the manager's rights, both admission policies and their parameters, the settings
and the manager's Deployment. The manager's health is on port 7700 (`/healthz`): it fails when a cell hasn't been
checked for three intervals.

## Run cells

```sh
fleetlayer-cells create acme --config cells.yaml --release 0.5.0 \
  --replica-key-id-file key-id --replica-secret-file secret --sse-key-file acme.sse-key
fleetlayer-cells list
fleetlayer-cells show acme
```

`create` makes the namespace, the manager's access to it, the cell's Secrets (a new admin token and audit key, and
the replica's settings and keys) and the Cell. With `encryption: sse-c` the replica is encrypted with a key of the
cell's own: `--sse-key-file` reads it, or makes one and writes it there. Keep that file outside the cluster: deleting
the cell deletes the cluster's copy, and without it the replica can't be read. S3 servers accept SSE-C only over
HTTPS.

| Command | What it does |
| --- | --- |
| `move <cell> --to <node>` | Stops the cell and starts it on the node, restored from its replica. |
| `failover <cell> [--to <node>]` | The same, without waiting for the old pod to stop: for a lost node. |
| `rollback <cell> --yes` | Back to the release before the last upgrade, with the database as it was just before it. It says how old that is first: writes since are lost. |
| `suspend <cell>`, `resume <cell>` | Stops the pod and starts it again, keeping the volume and replica. |
| `delete <cell> --yes` | Deletes the namespace, volume and Secrets, then the Cell. The replica stays in its bucket. |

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

## Testing it

`scripts/cells-policy-test` checks the admission policies against a real API server (k3s in Docker): the rendered pod
is admitted, every changed version of it is refused, and the manager's account can't act outside its rights.
`scripts/cells-e2e` runs a cell end to end on a two-node k3s with an S3 server over TLS: create, move, two rollouts
(the second to a release that never gets healthy, rolled back), a failover from a stopped node and delete, checking
after each step that the rows written before it are still there.
