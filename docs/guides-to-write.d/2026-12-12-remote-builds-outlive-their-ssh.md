## A remote build keeps running after you stop the ssh that started it

**What it is:** a script that runs a build on another machine with plain `ssh host "cargo test …"` (no terminal) can't
stop it. Killing the local ssh, or losing the connection, sends the remote command no hangup: there's no terminal to
hang up. A test that deadlocked kept its cargo and its test binary running on the build host for almost two hours,
long after the script had released its build slot. Nothing on the host noticed, because a quiet process never writes
to the closed connection and never gets SIGPIPE.

**How it was solved:** the remote command starts a small watcher first. It polls every two seconds for the remote
shell's parent (the ssh session) to change. When the session goes, the shell is handed to another parent, and the
watcher stops the command's systemd scope and process group. The watcher's own input and output go to `/dev/null`,
so it never holds the connection open, and the command kills it when it ends normally. `ssh -tt` would also deliver
a hangup, but a terminal changes line endings and mixes input into the output, which breaks scripts that read it.

**Where it lives now:** `scripts/on-dev` (`remote_run`). It belongs in a guide on running builds on a shared build
server from small machines.
