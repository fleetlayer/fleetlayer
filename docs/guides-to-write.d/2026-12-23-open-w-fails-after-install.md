## A Mac app started with `open -W` just after an install fails with -600

**What it is:** a background process that starts a Mac app through Launch Services (`/usr/bin/open -n -W -a <app>`)
straight after that app was reinstalled, or just after a restart, can get `Unable to block on application
(GetProcessPID() returned -600)`. `-600` is `procNotFound`: `open` asked for the new process before Launch Services had
it, and it exits with a failure with no window shown. Fleetlayer's approve-mac took that exit for the window closing,
so the approval request never appeared on the Mac. Two requests waited more than a day before anyone noticed.

**How it was solved:** a failure from `open` within 10 seconds of starting counts as a window that didn't open, not
one that closed. The request stays wanted and is tried again after 3 seconds, then 10 and 30 seconds, 2 minutes and
every 5 minutes. After three failed tries the plugin's health reports the request. The wanted requests are kept in a
file so a restart shows them again, and the plugin reads the events it missed while it wasn't running.

**Where it lives now:** `plugins/approve-mac/src/main.rs` and docs/approvals.md ("Setting it up on a Mac"). It belongs
in a guide on approving from a Mac, and in a general note on starting GUI apps from a daemon on macOS.
