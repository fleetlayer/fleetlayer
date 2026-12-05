# Run your own sync server

Fleetlayer's folder sync keeps plain folders the same on your machines through a server that only ever sees encrypted
files. This guide runs that server yourself: on a home server, a VPS or the machine your control plane is on. It keeps
every version of every file for as long as you choose, so an agent overwriting your notes or deleting a folder is a
restore, not a loss.

Nothing uses the server yet: the node plugin that syncs folders through it comes next. Until then this is for trying it
out and for running the sync engine's own clients against it.

## What it keeps

The server stores what devices send it: the file tree and each file's content, all encrypted on the device, file names
included. It sees sizes, counts and when things change, never what's in them.

Every version of every file is kept for the retention you set (30 days unless you change it) after a newer version
replaces it or the file is deleted. A device lists a file's versions and reads any of them back, a deleted file's too,
until the retention passes. Once an hour the server forgets the versions older than that and removes their content.
The current version of a file that still exists is never removed, and a kept version is never written over: a device
that sends other content under an old version's name is refused.

Whoever can read a file can read its kept versions too. Sharing a file, or moving it into a shared folder, lets the
people it's shared with read up to `history_days` of what it was before.

So the space it needs is what your files take now, plus everything written over or deleted in the last 30 days. Agents
that rewrite a large file all day need more than notes edited by hand: lower `history_days` for a folder like that, or
leave build output and anything git already keeps out of synced folders. `data_cap_bytes` limits what each account
stores now, not its history, so the disk has to allow for how much your agents rewrite.

## Install and start

The server is one program, `fleetlayer-sync-server`, with one settings file. It comes with every release, for Linux
and macOS: the installer puts it in `~/.local/bin` beside `fleetlayer`, or take it from the release's tarball for your
machine. In a container, run `ghcr.io/fleetlayer/fleetlayer-sync-server:<tag>` (x86-64 and ARM, signed like the
release; pin it by the digest in the release's `IMAGES` file). It reads its settings from `/config/sync-server.toml`
and keeps everything in the `/data` volume, so set `listen = "0.0.0.0:8445"` and `data_dir = "/data"`:

```sh
docker run -d --name sync -p 127.0.0.1:8445:8445 \
  -v /etc/fleetlayer/sync-server.toml:/config/sync-server.toml:ro \
  -v fleetlayer-sync:/data ghcr.io/fleetlayer/fleetlayer-sync-server:<tag>
```

Its settings:

```toml
# /etc/fleetlayer/sync-server.toml
listen = "127.0.0.1:8445"
data_dir = "/var/lib/fleetlayer-sync"
# Turn on while you create your accounts, then off again.
new_accounts = true
# How many days a version is kept after it's replaced or deleted (at least 1).
history_days = 30
# The most each account may store, in bytes (10 GiB). History doesn't count against it.
data_cap_bytes = 10737418240
# The largest request it reads: a little more than the largest file you sync (256 MiB).
max_request_bytes = 268435456
```

Start it with `fleetlayer-sync-server /etc/fleetlayer/sync-server.toml`, from a systemd unit or a container, and
restart it when you change the settings. It writes everything to `data_dir`: its index (`index/`) and each version of
each file (`documents/`, one file per version).

## Files in a bucket, locked

The server can keep every version in an S3-compatible bucket (AWS S3, MinIO, Backblaze B2 and others) in place of
`data_dir/documents`, and lock each one with S3 Object Lock. A locked version can't be removed by anyone until its lock
passes, not even with the server's own storage keys: a stolen server, a bug, or an agent let loose with those keys
can't erase your files or their history. Each version is locked for `history_days` when it's written. A file's current
version is locked again whenever less than half of that is left, and once a newer version replaces it (or the file is
deleted), its lock is extended to `history_days` after that, within the hour. Each extension names the exact copy the
server wrote, so a copy someone else writes over the same name gets nothing. The index stays in `data_dir`.

1. **Create the bucket with Object Lock on.** Most services only allow it when the bucket is created; it turns on
   versioning too. Don't set a default retention: the server locks each version itself.
2. **Add a lifecycle rule** that permanently removes noncurrent versions a day after they become noncurrent (or after
   their lock passes, if the service asks) and cleans up expired delete markers. When the server removes a version it
   only adds a delete marker; without the rule the locked bytes stay, and are paid for, for good.
3. **Give the server its own keys** for that bucket (or a prefix of it) that may write, read and delete objects, read
   a version, and read and set their retention (`s3:PutObject`, `s3:GetObject`, `s3:GetObjectVersion`,
   `s3:DeleteObject`, `s3:GetObjectRetention`, `s3:PutObjectRetention`), and nothing else: no
   `s3:BypassGovernanceRetention` and no `s3:DeleteObjectVersion`.
4. **Add it to the settings**, with the secret key in a file only the server's user can read:

```toml
[s3]
endpoint = "https://s3.eu-central-1.amazonaws.com"
region = "eu-central-1"
bucket = "my-sync"
prefix = "sync/"
access_key_id = "AKIA..."
secret_access_key_file = "/etc/fleetlayer/sync-s3-secret"
# "compliance": nobody can remove a locked version early, the account's owner included.
# "governance": anyone with s3:BypassGovernanceRetention can. Leave it out for no lock.
object_lock = "compliance"
```

Services that only answer at `bucket.host` take `path_style = false`.

**The check at every start.** Before it serves anything, the server writes a small probe locked for a day, reads its
lock back, tries to remove that locked version (asking to bypass a governance lock), and checks the version is still
there. It refuses to start, saying why, if the bucket doesn't keep versions, if it didn't lock the probe (Object Lock
is off, the service ignores it, or the keys can't read retention), or if the removal worked (the keys can bypass the
lock). Each start leaves one probe under `<prefix>fleetlayer-probe/`, behind a delete marker, which the lifecycle rule
removes once its lock passes. When extending locks or removing old versions keeps failing, `/health` fails.

Choose the storage when you set the server up: moving an existing server's files from `data_dir` to a bucket isn't
supported yet. Deleting an account removes it from the index at once, while its locked copies stay in the bucket
until their locks pass.

Choose `compliance` unless you need a way out: with it, a version written by mistake (a huge file) costs its storage for
`history_days` and nothing can remove it sooner. With `object_lock` left out, the bucket only stores the versions, and
the server's keys can remove them.

## TLS in front

The server speaks plain HTTP and expects a reverse proxy in front of it with TLS (Caddy, nginx, Traefik). Each request
is signed with the account's key and refused when it's more than five minutes old, but only TLS stops someone on the
network from reading a request and sending it again within those five minutes. With Caddy:

```
sync.example.com {
    reverse_proxy 127.0.0.1:8445
}
```

Raise the proxy's body limit to match `max_request_bytes` if it has one.

## Accounts

`new_accounts = true` lets anyone who reaches the server create an account. Turn it on, create the accounts you need
from each person's first device, then set it back to `false` and restart. An account can only be made by its own key,
and the devices it adds share that key.

## Watch it

`GET /health` answers `ok` when the server is up and its hourly pruning is working. It answers 503, with the reason,
when pruning hasn't succeeded for three hours (it failed every time, or never ran), so a server that's up but no longer
cleaning out old versions (a full disk, storage it can't reach) fails the check. Point your uptime checks at it
([Monitoring](monitoring.md)), through the proxy so TLS is checked too.

## Back it up

`data_dir` is the whole server. Back it up with the server stopped, or with a snapshot of its filesystem (ZFS, LVM,
a VM snapshot), so the index and the documents are from the same moment. A copy taken while it writes can have an
index naming a version whose file isn't copied yet. See [Backups](backups.md).

With a bucket, `data_dir` holds only the index, which is small: back it up as often as you like. The bucket's versions
are useless without it (they're named by file and version, all encrypted), so keep the backup somewhere other than the
server.

## Move it

Stop it, copy `data_dir` and the settings file (and the secret key file, with a bucket) to the new machine, start it
there, and point your DNS or proxy at the new address. A bucket stays where it is. Accounts, files and history come with the folder; nothing in it names the machine.
