# Set up a node that keeps running

You've added a second machine to your fleet: a Linux server, a Mac, or a second Unix user on a machine you already
use. Running `fleetlayer-node` in a terminal works until you close the terminal, log out, reboot or update. This guide
sets the node up as a service that starts at boot, stays up when nobody is logged in, updates itself, and tells a
monitor when it stops doing its job.

Ask your agent to add the machine. The steps below are what it does, run as the user the node will run as. A few need
you in person (a sudo password, a macOS privacy prompt); those are marked **You:**.

The shape:

- **Installed by the installer**, so it can update itself from later releases.
- **Enrolled with a token** from your control plane, kept in a file only its user can read.
- **Run by the machine's own service manager** for its user: a systemd user service on Linux, a launchd agent on
  macOS. `fleetlayer-node install` writes and starts it.
- **Watched by a heartbeat** that goes red when a plugin stops or the link to the control plane drops, and stops
  arriving when the node dies.

If everything still lives on one laptop, [`fleetlayer up`](laptop.md) does all of this (and starts the control plane,
the gateway and the rest) in one command. This guide is for a node that joins a fleet whose control plane is elsewhere.
The examples use `server` for the new node and `control.example.com` for the control plane.

## 1. Install the binaries

As the user the node will run as, on the new machine:

```sh
curl -fsSL https://fleetlayer.ai/install | sh
```

It puts the latest release in `~/.local/lib/fleetlayer/`, checked against the release's checksums, and links each
binary from `~/.local/bin`. If it prints "Add ~/.local/bin to your PATH", do that before step 3: the service
remembers the PATH you install it with.

## 2. Enrol it

On the machine that runs the control plane:

```sh
fleetlayer admin node add server
```

It prints the node's token once. Enrolling the same name again replaces the token. For a machine you delete and
recreate (a build box from cloud-init), print a one-time join token instead (`--join-token`) and see [Machines you
delete and recreate](recreated-machines.md); `fleetlayer admin node rotate-token server` gives a node a new token. It finds the database
`fleetlayer up` made by itself; on a control plane that keeps it elsewhere, add `--db <path>` (or set
`FLEETLAYER_CONTROL_DB`).

Back on the new machine, save the token where only this user can read it, without putting it in a command line or
shell history (piped over SSH from the control plane's machine, say):

```sh
mkdir -p ~/.config/fleetlayer
(umask 077; cat > ~/.config/fleetlayer/node-token)     # the token on standard input
```

`~/.config/fleetlayer/node.yaml`:

```yaml
name: server                     # the name you enrolled
control:
  url: wss://control.example.com/v1/link     # ws:// only on a private network
  token_file: ~/.config/fleetlayer/node-token
plugins:
  - name: herdr
    command: fleetlayer-herdr
  - name: claude-code
    command: fleetlayer-claude-code
```

Set `name:` to the enrolled name. Without it the node names itself after the machine (plus `-<user>` for a user other
than the machine's first), and if that differs, its log says "the control plane knows this node as …".

## 3. Install it as a service

```sh
fleetlayer-node install
fleetlayer status
```

`install` reads node.yaml first and refuses a broken one, so a typo doesn't become a service that restarts forever.
Then it writes the service file and starts it:

| | Service file | Logs |
|---|---|---|
| Linux | `~/.config/systemd/user/fleetlayer-node.service` | `journalctl --user -u fleetlayer-node` |
| macOS | `~/Library/LaunchAgents/dev.fleetlayer.node.plist` | `~/Library/Logs/fleetlayer-node.log` |

Both restart the node 10 seconds after it exits. The service runs `~/.local/bin/fleetlayer-node` when that's the
binary you ran, and it gets the PATH of the shell you ran `install` from, which is where it finds its plugins, herdr
and `claude`. So run `fleetlayer-node install` again after you change your PATH, move the binary or edit node.yaml.

A PATH that works in your shell can fail in a service. Your shell expands `~` and `$HOME` in it and looks in relative
entries (`./node_modules/.bin`) from wherever you are; launchd and systemd do neither, and the service runs in another
folder. So `install` writes the PATH as a service can use it: `~` and `$HOME` expanded against the account's home, and
relative, empty and repeated entries dropped. Without that, a program the shell found in `~/.local/bin` (herdr, say)
was "No such file or directory" for the service. For the same reason, `fleetlayer up` writes the full path of the
programs plugins run (herdr's `program:`, the summaries plugin's `claude:`) into their config.
On macOS it unloads the old copy and loads the new one; on Linux it restarts the service.

`fleetlayer status` should say `linked to the control plane` and list each plugin as running. `--no-start` writes the
service file without starting it, and `fleetlayer-node uninstall` stops the service and removes its file.

## 4. Keep it running when you log out

**On Linux**, a user's systemd services stop when that user's last session ends, and start again only when they log
in. Turn on lingering so they start at boot and stay up (`fleetlayer-node install` prints the same reminder):

```sh
loginctl enable-linger "$USER"
```

**You:** for another user it takes sudo, `sudo loginctl enable-linger <user>`, so it's yours to type unless your agent
already has sudo on that machine.

**On macOS**, the node runs as a launchd agent in your own login session, never as a system-wide LaunchDaemon. Plugins
such as [ai-auth](../plugins/ai-auth.md) write Claude Code's sign-in to your login keychain,
and that needs the keychain unlocked. A LaunchDaemon, or an SSH session on a Mac whose keychain is locked, fails with
"User interaction is not allowed".

## 5. Updates

A node installed by the installer checks for a new release about every 6 hours, each node at its own random moment in
the interval (the first at least 5 minutes after it starts), so machines behind one address don't all ask at once. It
reads github.com's release pages and download links, not GitHub's API, whose limit nodes behind one address would
share (a node following main, below, asks the API only when git isn't installed). A failed check is retried within minutes, and once checks have failed for a whole interval, the node says so in
its heartbeat. When a new release is out, the node downloads it, checks it against the release's checksums, unpacks it under `versions/<tag>/`,
renames each new binary over the live one, and exits so the service manager starts the new version. Choose how much
of that it does in node.yaml:

```yaml
update:
  mode: auto        # auto: install it. notify: only log that it's out. off: don't check.
  every_hours: 6
```

The default is `auto` for a node the installer put in `~/.local/lib/fleetlayer/`, and `notify` for one installed any
other way (a package, Ansible, a build from source), since whatever installed it should update it. Such a node only
logs that a release is out, even with `mode: auto`.

Releases are tagged once per set of features, and each one can need a backup or a look at the release notes first.
Set `mode: notify` on a machine where you want to choose the moment.

**Only signed releases.** The node installs only a release signed by Fleetlayer's release workflow, and checks the
signature itself. A refused update leaves the node as it was and shows as a problem in its heartbeat ([Only signed
releases](../releasing.md#only-signed-releases)).

**Following main.** `channel: main` under `update:` makes the node follow every commit on main that passed CI instead
of releases: the newest main build at least `min_age_minutes` old (30 by default), never past the commit its control
control plane runs, so the control plane always goes first. It always checks the main build workflow's signature. If the control plane hasn't named its build for a day, or hasn't taken a build that's been out a day, the node says
so in its heartbeat: update the control plane, and its nodes follow. Each build the node updates itself to (on either channel)
is on trial for ten minutes: if it hasn't linked to its control plane by then, a plugin that ran on the build before
never ran on it (or is broken at the end), or it crashes three times (even before it reads node.yaml), the node goes back to the build
before it and says so in its heartbeat, with the error its last failed start gave. A build that can't read node.yaml
when the build before it can (it dropped a setting the file still names) goes back at its first start, and the
heartbeat names the setting. That build is held for a day and tried once more, then held
for good if it fails again. A node.yaml that no build can read (a typo, a setting that was never there) isn't the build's
fault: the build is held only until node.yaml changes, so fixing the file lets the next update check take it again,
and such a failure never counts towards holding it for good. `fleetlayer-node retry-updates` clears every hold
after you've fixed what made a build fail. A node the control plane refuses for its keys (rebuilt or restored with new ones, until it
joins again or is added again) can't link on any build, so its trial waits instead of going back, and starts again
once it's let in; but a build that presents other keys than the one before it (a key it couldn't read and made anew)
caused the refusal itself, and goes back. A node updates only while it's linked and no build is on trial. Going back assumes the
older build can read today's node.yaml: a release that renames a setting says so in its notes
([Following main](../releasing.md#following-main)).

**Upgrading by hand.** Rerun the installer, then `fleetlayer-node install`. Steps for old installs are in the
[changelog](../changelog.md#upgrading-from-an-older-release).

**Where the files are, and going back.** The live binaries sit directly in `~/.local/lib/fleetlayer/`
and keep the same paths from one release to the next: an upgrade first copies every new binary beside the old one, and
only once they're all copied renames them over the old ones. A copy that fails (a full disk) changes nothing, and a
node stopped halfway through the renames (a crash, a reboot) finishes them when it next starts, so a node never runs a
mix of two releases. `VERSION` there names the live release, and `versions/<tag>/` keeps the live release and the one before as
they were unpacked. To go back, copy the binaries from `versions/<tag>/` over the live ones and restart the node (set
`update: {mode: notify}` first, or it updates again). The fixed path is what lets macOS keep the permissions you gave the node
across upgrades ([Releases and updates](../releasing.md)).

**What a self-update relinks.** The node repoints the links for every binary in the release: `fleetlayer`,
`fleetlayer-node`, the plugins, `fleetlayer-control`, `fleetlayer-gateway` and `fleetlayer-pages`.

**New binaries in a release.** A release can add a binary the old node didn't know, so the update that installed it
didn't link it. When the new node starts from the installer's folder, it links any of its release's binaries that have
no link in `~/.local/bin` yet. It never replaces a file or link that's already there, so a link you pointed elsewhere
stays yours. A node installed some other way doesn't do this: add the new binary to whatever put the others on PATH.

**The tool keeper.** When the node shares a tool whose servers it keeps for their callers (`reattach_secs`, the
shared browser), `install`, and the node each time it starts, also set up a second small service,
`fleetlayer-node keeper` (`dev.fleetlayer.keeper` on a Mac, `fleetlayer-keeper.service` on Linux). It runs those
servers so the node's own restarts don't end them, and is removed when no tool needs it. It's never restarted from
the node: it moves to a new version by itself when it holds no server. A server whose program an update replaced (or
removed) isn't kept past its caller's connection: the keeper stops one nobody is connected to, and the node neither
takes one back after its restart nor keeps one for a caller who left, so the caller's next connection starts the new
program. One still running a replaced program after 6 hours (its caller never disconnects) turns the node's health
red.

## 6. Monitor it

A service manager restarts a node that crashes. It doesn't notice a node that's running but has lost its link, or
whose plugin keeps failing. The heartbeat does:

```yaml
heartbeat:
  url: https://gatus.example.com/api/v1/endpoints/fleetlayer_server/external
  token_file: ~/.config/fleetlayer/heartbeat-token
  every: 60
```

The node logs an error when it can't read `token_file`. A monitor that refuses a report shows in the node's log as
`heartbeat: <url> answered <status>`, so check the log once after setting this up.

After a minute's grace at start, the node posts `?success=true` every `every` seconds, or `success=false` with the
reasons when something is wrong:

- an enabled plugin isn't running, or reports a problem;
- the link to the control plane is down, when one is configured;
- a sync has waited over an hour for a person to unblock it (an approval, a changed key, an access rule);
- a delivered secret was redacted from data leaving the node in the last day (rotate it);
- a role window didn't close cleanly;
- a remote MCP server this node shares fails its check;
- a shared browser's agents had three navigations in a row time out before their page started to load;
- a shared command's program is missing;
- the gateway's `/healthz` isn't answering, when node.yaml names the gateway;
- it refused something a control plane marked `untrusted` asked of it, in the past day
  ([what an untrusted control plane can't make a node do](../access-control.md#what-an-untrusted-control-plane-cant-make-a-node-do));
- rarer ones: an update refused for its signature, the audit log's receipts failing, too many files open.

`fleetlayer status` shows which. When the node dies, the reports stop,
and the monitor's own timeout raises the alert. The URL takes the form Gatus external endpoints use; the
[laptop gateway](laptop.md#when-something-stops) takes the same heartbeats, if you don't run Gatus.

## A second Unix user on the same machine

Each Unix user runs a node of their own, enrolled under its own name. A second user is the way to keep an agent you
trust less apart from yours: for one that reads email or other text strangers wrote, follow
[Run an agent that reads strangers' text](untrusted-input.md), which adds the access rules.

On Linux, turn on lingering for the new user before anything else (`sudo loginctl enable-linger <user>`): it starts
that user's systemd instance, which their services need. Then switch to them (**You:** both take sudo, unless your
agent has it). `sudo -iu <user>` gives you a login
shell without the variable systemd's user commands look for, so `systemctl --user` (and `fleetlayer-node install`,
which runs it) fails with "Failed to connect to bus". Set it yourself:

```sh
sudo -iu server
export XDG_RUNTIME_DIR=/run/user/$(id -u)
fleetlayer-node install
fleetlayer status
```

`fleetlayer status` needs it too: the node's socket is under `$XDG_RUNTIME_DIR` when the service runs, and the
command looks for it there.

## Test nodes on a machine where people work

A node you start by hand to try something (a policy, a plugin) shares the machine with the real node and with people
working in their tabs. Three things keep it out of their way.

**Turn off typing.** When a session has no messaging socket, the node types the message into the session's terminal
through herdr. A test node with only the herdr plugin always falls back to typing, so a test message lands in the
middle of what someone is typing in that tab. In the test node's node.yaml:

```yaml
typing_fallback: false     # such messages fail at once instead
```

**Give it its own instance.** `FLEETLAYER_INSTANCE` runs a second node under the same
account without touching the real one: its own launchd label or systemd unit (`dev.fleetlayer.test.node`,
`fleetlayer-test-node.service`), its own config and state under the `HOME` you give it, and its own socket. Pointing
`XDG_CONFIG_HOME` somewhere else isn't enough: `fleetlayer-node install` would replace the real node's service.

```sh
export FLEETLAYER_INSTANCE=test HOME=~/fleetlayer-test
mkdir -p "$HOME/.config/fleetlayer"
cat > "$HOME/.config/fleetlayer/node.yaml" <<'YAML'
name: server-test
typing_fallback: false
YAML
fleetlayer-node install
fleetlayer status          # the same two variables point the command line at the test node
```

Enrol it under its own name if it should link to the control plane. Open a new shell to talk to the real node again;
`fleetlayer-node uninstall`, run with both variables set, removes the test node's service.

**Stop it carefully.** `pkill -f fleetlayer-node` also matches the shell running that command (its own command line
contains the pattern) and kills it. Put a bracket in the pattern so it can't match itself, and never use
`pkill -x fleetlayer-node` where the node runs as a service, since that stops the real one too:

```sh
pkill -f 'bin/[f]leetlayer-node'
```

## When it doesn't work

- **"No route to host (os error 65)" on a new Mac.** On macOS 15 and later, a program launchd starts that isn't
  Apple's can't reach addresses on your local network until it's allowed. **You:** accept the prompt on the Mac. The
  node retries with backoff, so it usually links once you do. If a fresh install keeps failing this way, check System
  Settings › Privacy & Security › Local Network.
- **"Bootstrap failed: 5: Input/output error"** when reinstalling on macOS: `launchctl bootout` returns before launchd
  has unloaded the service, and loading it again too soon fails. `fleetlayer-node install` waits until the old copy is
  gone and retries once. If you reload the plist by hand, wait the same way.
- **"Failed to connect to bus"** on Linux: `XDG_RUNTIME_DIR` isn't set, or the user has no systemd instance yet. See
  [A second Unix user](#a-second-unix-user-on-the-same-machine).
- **The node stops when you log out** on Linux: `loginctl enable-linger` isn't on for that user.
- **A plugin keeps restarting with "couldn't start fleetlayer-herdr: No such file or directory"**: the service's
  PATH doesn't include where it lives. Fix your PATH (or give the plugin's `command:` a full path) and run
  `fleetlayer-node install` again.
- **"the control plane knows this node as …"**: `name:` in node.yaml doesn't match the name you enrolled. Set it to
  the name in the message.
- **"invalid peer certificate: UnknownIssuer"**: the control plane's certificate comes from a private certificate
  authority the machine doesn't trust yet. Add the CA to the machine's store, or set `SSL_CERT_FILE` or `SSL_CERT_DIR`
  in the node's service, then restart the node ([A control plane, for several
  machines](../manual-setup.md#a-control-plane-for-several-machines)).
- **A command from a new release isn't found**: see "New binaries in a release" above.
- **"another node is already running on <socket> (pid N)"** (after the node has waited 10 seconds): a
  node already serves that socket, usually the real one while you start a second by hand. Stop it first, or give the
  second one its own instance with `FLEETLAYER_INSTANCE` (see "Test nodes" above).
- **"<path> exists and isn't a socket"**: something else is at the socket's path. Move it away, or set `socket:` in
  node.yaml.

Related: [Start here](../getting-started.md), [the node's link to the control plane](../link.md).
