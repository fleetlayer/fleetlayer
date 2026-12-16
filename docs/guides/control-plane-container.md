# Run the control plane in a container

When the control plane outgrows a laptop or a plain service on a server, it runs well as one container: one replica, a
volume for its database, two ports, and its access policy mounted from git. This guide sets it up on Kubernetes (k3s
works the same), and covers what goes wrong when it's run like any other web app: two copies writing one database, a
restart for every policy change, admin commands that lock the server out, and a container that won't stop. The same
points hold for Docker Compose or Nomad. The exact ports, paths and variables are in
[deploy/README.md](https://github.com/fleetlayer/fleetlayer/blob/main/deploy/README.md), the contract the image keeps.

## What you're setting up

- **One container, one replica.** The control plane keeps everything in one SQLite database, and SQLite has one
  writer. Two replicas would be two writers, so never scale it out; deploy it with the `Recreate` strategy, so the old
  pod has stopped before the new one opens the database.
- **A volume at `/data`.** The only place it writes. The root filesystem can be read-only.
- **Port 7600, private:** node links (a WebSocket), the API and `/healthz`. Behind your HTTPS ingress, on your private
  network only.
- **Port 7601, public:** webhooks (`/hooks/…`) and `/healthz`, nothing else. Put it behind a tunnel or proxy that
  passes only `/hooks/` to it.
- **Secrets mounted as files:** the admin token, and the audit log's key. The control plane holds no credentials of
  yours: the people's sign-ins and the agents' tokens stay on their machines.

## The image

`deploy/Dockerfile` builds `fleetlayer-control` on distroless `nonroot` (uid and gid 65532), with
`fleetlayer-control serve` as its entrypoint. Build it yourself or use a release's image.

## A Kubernetes example

A namespace of its own, a volume, the two secrets, the policy, the server and its service. Adjust the names, the
storage class and the image:

```yaml
apiVersion: v1
kind: Namespace
metadata:
  name: fleetlayer
---
apiVersion: v1
kind: PersistentVolumeClaim
metadata:
  name: control-data
  namespace: fleetlayer
spec:
  accessModes: [ReadWriteOnce]
  resources:
    requests:
      storage: 5Gi
---
apiVersion: v1
kind: Secret
metadata:
  name: control-secrets
  namespace: fleetlayer
type: Opaque
stringData:
  admin-token: "<64 random characters>"
  audit-key: "<at least 32 random characters; keep a copy outside the cluster>"
---
apiVersion: v1
kind: ConfigMap
metadata:
  name: control-policy
  namespace: fleetlayer
data:
  policy.yaml: |
    version: 2
    default: deny
    # … your policy, from git (docs/access-control.md)
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: control
  namespace: fleetlayer
spec:
  replicas: 1
  strategy:
    type: Recreate
  selector:
    matchLabels:
      app: fleetlayer-control
  template:
    metadata:
      labels:
        app: fleetlayer-control
    spec:
      securityContext:
        runAsNonRoot: true
        runAsUser: 65532
        runAsGroup: 65532
        fsGroup: 65532
        fsGroupChangePolicy: OnRootMismatch   # keeps the keys at 600 across restarts (see below)
      containers:
        - name: control
          image: <registry>/fleetlayer/control:<version>
          ports:
            - name: api
              containerPort: 7600
            - name: hooks
              containerPort: 7601
          env:
            - name: FLEETLAYER_CONTROL_POLICY_FILE
              value: /policy/policy.yaml
            - name: FLEETLAYER_CONTROL_ADMIN_TOKEN_FILE
              value: /secrets/admin-token
            - name: FLEETLAYER_CONTROL_AUDIT_KEY_FILE
              value: /secrets/audit-key
          readinessProbe:
            httpGet:
              path: /healthz
              port: api
          livenessProbe:
            httpGet:
              path: /livez
              port: api
            periodSeconds: 20
          securityContext:
            readOnlyRootFilesystem: true
            allowPrivilegeEscalation: false
          volumeMounts:
            - name: data
              mountPath: /data
            - name: policy
              mountPath: /policy
              readOnly: true
            - name: secrets
              mountPath: /secrets
              readOnly: true
      volumes:
        - name: data
          persistentVolumeClaim:
            claimName: control-data
        - name: policy
          configMap:
            name: control-policy
        - name: secrets
          secret:
            secretName: control-secrets
---
apiVersion: v1
kind: Service
metadata:
  name: control
  namespace: fleetlayer
spec:
  selector:
    app: fleetlayer-control
  ports:
    - name: api
      port: 7600
      targetPort: api
    - name: hooks
      port: 7601
      targetPort: hooks
```

Then point your ingress at port 7600 on your private network. Nodes keep a WebSocket open to it, so it must pass
upgrades through unbuffered, with an idle timeout well over the link's 30-second ping. If the ingress's certificate
comes from your own certificate authority, add that authority to each node's machine, or name it with `SSL_CERT_FILE`
or `SSL_CERT_DIR` in the node's environment, and restart the node
([Set it up by hand](../manual-setup.md#a-control-plane-for-several-machines)). Point a tunnel at port 7601 for
webhooks only (a path rule for `^/hooks/`, everything else 404). Enrol the first node with
`kubectl exec -n fleetlayer deploy/control -- fleetlayer-control node add <name>`, and continue with
[Add a machine](node-services.md).

**Or let the control plane end TLS itself**, so the ingress never reads node tokens or links: a `tls:` block in its
settings file (mounted like the policy, named with `FLEETLAYER_CONTROL_CONFIG`) gets it a certificate of its own
(TLS-ALPN-01, no DNS token, no port 80) on HTTPS ports of its own, and the ingress only passes connections through by
name (SNI), with Traefik's `IngressRouteTCP` and `passthrough: true`, say. `tls.dir` holds its private key, so put it
on the volume, never in a ConfigMap. Keep `fsGroupChangePolicy: OnRootMismatch` beside `fsGroup`: without it, every
restart makes the volume's files readable by the group, and the control plane reports itself degraded until the keys
are back at 600. [HTTPS from the control plane itself](../tls.md) has the settings.

**Readiness and liveness are different checks on purpose.** `/healthz` answers once the database does, so it's the
readiness probe. `/livez` answers while the server answers at all, without touching the database, so a slow disk
never gets the server restarted. Leave `/healthz` out of liveness.

## The policy, from git, without restarts

The access policy decides what every agent may do, so keep it in git where the agents it limits can't change it, and
let the server apply it: `FLEETLAYER_CONTROL_POLICY_FILE` names the mounted file, and the server applies it when it
starts and checks it every 10 seconds. A ConfigMap update reaches the pod within about a minute, and takes effect with
no restart.

Don't restart the pod on every policy change (an init container running `acl apply`, plus a tool such as Reloader).
Each restart drops every node's link for as long as the new pod takes to start, and agents' calls fail meanwhile.
Watching the file for changes doesn't work either: a ConfigMap update swaps a symbolic link, which file watchers
miss, so the server compares the file's content instead.

A file that isn't a valid policy is refused: the policy already applied keeps deciding, the error is logged, and
`/healthz?strict` answers 503 until the file is fixed. Check a change in CI before it's merged, with
`fleetlayer admin acl apply <file> --check` and `acl test` ([Access control](../access-control.md)).

## Admin commands

Run them in the server's own container, against the same database:
`kubectl exec -n fleetlayer deploy/control -- fleetlayer-control acl explain …`.

- **Commands that only read** (`audit verify`, `acl explain`, every `list`) open the database without changing it, so
  they never hold up the server's writes. That wasn't always so: a reading command that set up the database the way
  the server does took its write lock, and the server's audit writes timed out ("database is locked"), refusing
  access decisions for about 20 seconds. They also refuse a database whose schema isn't their own version's, so run
  admin commands from the same image as the server.
- **Commands that change it** take the write lock briefly, as the server does, and wait up to 15 seconds for it.
- **Don't mount the database read-only to make a command safe.** SQLite in write-ahead-log mode needs its `-shm` file
  writable even to read.
- **Name the database** with `--db`, or run the command where the server's environment says
  (`FLEETLAYER_CONTROL_DB`). The admin commands refuse to create a database at a path nobody named, so a command run
  from the wrong folder no longer makes a new, empty one quietly.

## Restarts and upgrades

On `SIGTERM` the control plane stops within a few seconds: it stops taking requests, closes each node's link with
"restarting" (WebSocket close code 1012), so the nodes reconnect as soon as the new pod listens, and closes the
database cleanly. Upgrades then cost nodes a few seconds of reconnecting.

With `Recreate`, the plane is down from the moment the old pod stops until the new one is ready, and everything that
runs before the new pod listens adds to that. An init container that downloads the binary did so on one deploy: about
25 of its 30 seconds down. Put the binary in the image (or on a volume filled before the old pod stops), so the gap is
only the restart itself. Plugins that read the plane on a timer retry within seconds after a failed read and report a
problem only after 90 seconds of failures, so a short gap doesn't fail their health checks. A token the plane
refuses (401, 403) is a problem at once: the plane is up, and waiting won't change its answer.

After an upgrade, check it from outside before you call it done, and roll back if the check fails:
`scripts/smoke https://fleet.example.com --hooks https://hooks.example.com --commit <sha>` (from the Fleetlayer repo;
it needs curl and jq) waits up to a minute for `/healthz` to answer healthy, checks that `/version` reports the commit
you deployed and that the webhooks port answers, and exits non-zero with the reason when any of that fails. Each
release's image passes the same check before it's signed.

The same matters for any service you write for your fleet. A process running as PID 1 in a container gets no default
action for `SIGTERM`: without its own handler, it keeps running until Kubernetes kills it at the end of the grace
period (30 seconds by default), and everything that depends on it gets errors while the new pod waits. Handle
`SIGTERM`, or run the process under an init (`tini`, `docker run --init`).

## Checking the audit log on a schedule

Every access decision goes into a tamper-evident log. The server checks it for you at `GET /v1/audit/verify`, so a
scheduled check needs only `curl` and a token, not the database or the audit key. Make a token for the check alone,
put it in a Secret, and run a CronJob:

```sh
kubectl exec -n fleetlayer deploy/control -- fleetlayer-control token add audit-check --scope admin
```

```yaml
apiVersion: batch/v1
kind: CronJob
metadata:
  name: audit-verify
  namespace: fleetlayer
spec:
  schedule: "17 * * * *"
  jobTemplate:
    spec:
      template:
        spec:
          restartPolicy: Never
          containers:
            - name: verify
              image: curlimages/curl:8.11.1
              command: ["sh", "-c"]
              args:
                - >-
                  curl -fsS --retry 5 --retry-connrefused
                  -H "Authorization: Bearer $(cat /token/token)"
                  http://control.fleetlayer:7600/v1/audit/verify
              volumeMounts:
                - name: token
                  mountPath: /token
                  readOnly: true
          volumes:
            - name: token
              secret:
                secretName: audit-check-token
```

A broken log answers 409, `curl -f` exits non-zero, and the job fails where your alerting sees it. Keep the retry on
refused connections: with a network policy, a new pod's first connections can be refused for a few seconds.

## Backups and monitoring

- **Back up with SQLite, never a file copy:** `sqlite3 /data/control.db ".backup '<target>'"`, or `VACUUM INTO`. A
  copy of the file taken while the server writes can be corrupt. [Backups](backups.md) has the rest.
- **Alert on `/healthz?strict`** from your uptime checker. It answers 503 while something is degraded: an audit write
  failed (access decisions are being refused), the policy file couldn't be applied, the database is busy, session status
  events are falling behind (over 500 waiting, `statusWaiting`), the database's background checkpoint hasn't finished
  for 5 minutes or its write-ahead log has grown past about 200 MiB, the server uses over 80% of its memory limit, or it has kept 80% of a CPU core busy for the last half hour.
  Plain `/healthz` stays 200 then, since a restart wouldn't fix any of those. Its `memory` says what the server uses now and at its peak, and the limit it runs under (the container's cgroup
  limit, `null` without one), in bytes. Its `cpu.share` is the share of one core it used over the last half hour
  (`null` for its first half hour). Its `database` gives the database file's size and its WAL's (`bytes`,
  `walBytes`), the space inside the file that pruning freed and that isn't given back yet (`freeBytes`), and
  `autoVacuum`: alert on growth with a condition such as Gatus's `[BODY].database.bytes < 2000000000`, set a little
  above what your fleet settles at once events have aged out. [Monitoring](monitoring.md) covers the nodes.
- **The database file shrinks after pruning.** The server gives the pages that pruning frees back to the disk a few
  MiB at a time, in the background, so `bytes` follows what's actually stored. A database made before this
  (`autoVacuum: "none"`, with a warning in `/healthz`) needs one rewrite first. The server does it at start for a
  file up to 256 MiB, and logs how long it took. For a bigger file, stop the server (scale it to 0) and run
  `fleetlayer-control vacuum` once from the same image, with the same volume and environment, so it finds the
  database (the image's entrypoint is `serve`: override it, as with `docker run --entrypoint fleetlayer-control …
  vacuum`). It needs free space for a second copy of the file, on `/data` and in the temporary directory
  (`SQLITE_TMPDIR`, else `/var/tmp` or `/tmp`), and prints how long it took.
