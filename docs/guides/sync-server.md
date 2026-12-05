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

The server is one program, `fleetlayer-sync-server`, with one settings file:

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

## Move it

Stop it, copy `data_dir` and the settings file to the new machine, start it there, and point your DNS or proxy at the
new address. Accounts, files and history come with the folder; nothing in it names the machine.
