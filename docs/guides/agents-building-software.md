# Notes for agents that build software on your machines

Agents that write and test code on small always-on machines (a VM with a few cores, a home server, a cheap VPS) keep
falling into the same few traps. Each one costs an afternoon the first time and a minute once you know it. This page
collects them, each as the trap, why it happens and the fix. Put the ones that apply into your agents' instructions
(`AGENTS.md` or `CLAUDE.md` in the repo), so the next session doesn't rediscover them.

## Big builds go to a build server

A Rust workspace's `target/` folder grows to tens of gigabytes, and a full build or test run keeps every core busy for
minutes. On a VM with four cores and 8 GB that means a full disk, swapping, and every other agent on the machine
slowing to a crawl. Keep the agents where they are and send the builds somewhere bigger.

Fleetlayer's own [`scripts/on-dev`](../../scripts/on-dev) is a worked example, a few hundred lines of shell. Each
command copies the checkout to the build server over SSH, then runs cargo there:

```sh
scripts/on-dev check            # cargo check on the build server
scripts/on-dev clippy           # clippy --all-targets -D warnings
scripts/on-dev test -p fleetlayer-node    # anything after the command goes to cargo
scripts/on-dev build            # cargo build
scripts/on-dev lock -p <crate>  # after changing that crate's dependencies: its lock entries only, copied back
scripts/on-dev format           # cargo fmt there, the formatted .rs files copied back (the git hook does it per commit)
scripts/on-dev sync             # only copy the checkout there
scripts/on-dev clean            # delete this checkout's copy and its target/ there
```

What makes it work:

1. **The host is set per machine, outside git.** It reads `$FLEETLAYER_DEV_HOST`, or a gitignored `.dev-host` file at
   the checkout's root, and stops with a clear message if neither is set. The repo never names a hostname. The file
   can list several hosts, one per line, each with its own build-slot name and memory limits. Each checkout always
   uses the same host for each kind of command (picked from its name), so its `target/` stays warm there.
2. **One copy per checkout.** The remote folder is named after the checkout's directory, so each git worktree gets
   its own copy and its own `target/`. Two agents in two worktrees never fight over one build folder.
3. **Only the source is copied.** `rsync --filter=':- .gitignore' --exclude=.git --delete-after` skips everything
   gitignored (the local `target/` included) and removes files you deleted locally.
4. **It leaves room for others.** Cargo runs under `nice -n 10`, pinned to 8 cores, inside a memory scope (by default
   12 GB with `-j 8` for build and test, 6 GB with `-j 4` for format, check and clippy, both settable per host), after
   taking a build slot, so many agents share the build server without overloading it ([Many agents, a few build
   machines](shared-build-machines.md)). Pick numbers that suit your server.
5. **The exit code comes back.** The script returns cargo's status (it reads `PIPESTATUS` past the output filter), so
   an agent can tell a failed test from a passing one.

The same shape works for any heavy toolchain: copy the source, run the command remotely, copy back only what the
command was meant to change.

### Syncing with `rsync -a` can make cargo skip a changed file

The trap: you change a file, sync it with `rsync -a`, build on the server, and the build uses the old code. It reports
errors about things that plainly exist in your copy, or passes when it shouldn't.

Why: `-a` includes `-t`, which copies each file's modification time from your machine. Cargo decides whether a file
changed by comparing its modification time with the last build's. If the copied time is older than the server's last
build (a local clock running behind is one way), cargo thinks the file is unchanged and skips it.

The fix: copy by content and let changed files get a fresh time on the server.

```sh
rsync -rlpD --checksum --delete-after --filter=':- .gitignore' --exclude=.git ./ server:/path/to/checkout/
```

`-rlpD` is `-a` without `-t` (and without owner and group), so every file rsync writes gets the server's current time,
which is always newer than the last build. `--checksum` makes rsync compare files by content. Without it, the
modification times would never match and rsync would rewrite every file on every sync, which gives each one a new time
and makes cargo rebuild the whole workspace.

## Format in a git hook, and never fail CI on formatting

A formatter's complaint finds no bugs, yet a `cargo fmt --check` gate in CI costs an agent a whole round trip: push,
wait a quarter of an hour, read "Diff in src/lib.rs", format, push again. Agents loop on it, and some have pushed past
it through a pipe that hid the exit code. Format in the pre-commit hook instead, with Lefthook's `stage_fixed: true`,
so the formatted file is what gets committed, and drop the check from CI. A commit made with `--no-verify` lands
unformatted; the next commit that touches the file formats it.

The hook mustn't need a Rust toolchain on a small agents VM. Fleetlayer's [`scripts/format-rust`](../../scripts/format-rust)
uses the machine's `rustfmt` when there is one, and otherwise sends the staged files through `rustfmt` on the build
server in one SSH connection, reading stdin and writing stdout: nothing is copied, no build slot is taken, and it
takes half a second. Two details matter:

- **Each file's own settings.** `rustfmt` on stdin doesn't look for a `rustfmt.toml` or know the crate's edition, so
  the script finds the nearest `rustfmt.toml` (a forked crate may keep its own) and the crate's `edition`, and passes
  both. Without them, a crate kept at an older edition gets reformatted from top to bottom.
- **Never block a commit.** If neither `rustfmt` nor the build server answers, the hook says so and lets the commit
  through: nothing checks formatting later, so a skipped run costs only a noisier diff next time.

The rest of the hook ([`lefthook.yml`](../../lefthook.yml)) reports misspellings in the staged files (`typos`, which
never rewrites them: a rewrite inside a string once broke a test literal), scans them for secrets (Betterleaks) and
lints changed workflows (actionlint); the pre-push hook runs [`scripts/lint`](../../scripts/lint), the same command CI's
Lint workflow runs, with the tools pinned in `mise.toml`. Run fixers one after another (`parallel: false`): two of them
rewriting the same file at once lose one's changes.

## A GitHub organization can't be created from the CLI or the API

The trap: an agent setting up a new project tries to create its GitHub organization with `gh` or the REST API and gets
a 404, however many scopes the token has.

Why: the endpoint for creating organizations, `POST /admin/organizations`, exists only on GitHub Enterprise Server.
On github.com it answers 404.

The fix: a person creates the organization once, in the web UI at github.com/account/organizations/new. After that an
agent can do the rest from the CLI, starting with the repos:

```sh
gh repo create my-org/my-project --private
```

If your agents set up projects end to end, write this into their instructions as a step that waits for you, so they
ask instead of hunting for a workaround.

## Screenshots of a web UI from a small headless VM

The trap: an agent has built or changed a web page and needs to see it, on a VM with no desktop. Installing a fresh
browser is a large download, the version it fetches may not match the Playwright library already there, and signing in
to real services to reach each state of the page is slow and leaves real side effects.

The fix has two parts.

**Use a browser that's already on the machine.** If anything on the machine has used Playwright, its browsers are in
`~/.cache/ms-playwright`. The small headless build, `chromium_headless_shell`, is enough for screenshots. Use
`playwright-core`, which doesn't download browsers, and when its version expects a different browser build than the one
installed, point `executablePath` at the binary you have:

```sh
ls ~/.cache/ms-playwright/
# chromium-1255  chromium_headless_shell-1255  ffmpeg-1013
```

```js
// shot.mjs (an ES module, so top-level await works): node shot.mjs
import { chromium } from 'playwright-core';

const shell = 'chromium_headless_shell-1255/chrome-headless-shell-linux64/chrome-headless-shell';
const browser = await chromium.launch({
  executablePath: `${process.env.HOME}/.cache/ms-playwright/${shell}`,
});
const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
await page.goto('http://127.0.0.1:8080/');
await page.screenshot({ path: 'home.png', fullPage: true });
await browser.close();
```

The folder names carry the browser's build number, so list the folder rather than copying the path above.

**Serve the real page against a small mock of its API, on localhost.** A short script that serves the page's real HTML,
CSS and JavaScript files and answers its API calls with canned responses lets the agent show every state: an error, a
half-finished flow, a form filled in wrongly, the finished screen. Nothing signs in to anything, and nothing listens
beyond `127.0.0.1`. Because the page files are the real ones, a screenshot shows what users will see.

## A web page for secrets that ships inside a Rust binary

Some small services need a page of their own: a sign-in hub that passes login links and codes through, a settings page
for an internal tool. When that page handles secrets, a strict Content Security Policy is worth having, and building
the page into the binary makes one easy. Fleetlayer's AI auth hub (`plugins/ai-auth/src/hub.rs`
and its `web/` folder) does it this way.

The design:

- **The page's files are built into the binary.** The HTML, CSS and JavaScript are embedded with `include_str!` and
  served from the program's own routes (`/assets/app.js`, `/assets/hub.css`). Nothing is fetched from a CDN, and the
  page can't drift from the program that serves it.
- **One response layer sets the security headers on every answer:**

  ```text
  Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self';
                           connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'
  X-Frame-Options: DENY
  Referrer-Policy: no-referrer
  X-Content-Type-Options: nosniff
  ```

  Since scripts and styles come only from the page's own address, no `unsafe-inline` is needed, and an injected
  `<script>` won't run.
- **A test checks it.** The hub's tests fetch each route and assert that the policy is there and has no
  `unsafe-inline`, and that the page has no inline script.

The footguns:

1. **Inline `style=""` attributes are blocked too.** `style-src 'self'` covers them, so a progress bar written as
   `style="width: 40%"` silently loses its width. Set a CSS custom property from JavaScript instead, which the policy
   allows, and use it in the stylesheet:

   ```js
   el.style.setProperty('--pct', `${el.dataset.pct}%`);
   ```

2. **A link to an outside sign-in page leaks your page's address** in the `Referer` header unless the page sends
   `Referrer-Policy: no-referrer`.
3. **A native `<dialog>` closed with Escape fires `cancel`, and nothing else.** If the dialog stands for work running
   on the server (a sign-in program waiting for a code), the `cancel` handler must also tell the server to stop it.
   Otherwise the program keeps running until its own timeout. The hub's handler calls `preventDefault()` and then the
   same cancel function as its Cancel button, which sends `DELETE /api/flows/<id>`.

## Many agents share one GitHub API limit

The trap: CI checks start failing with "API rate limit exceeded", in every session at once, and nothing works on
GitHub from the command line until the hour turns over.

Why: GitHub allows 5,000 API requests an hour per user, and every session that runs `gh` as you draws from the same
5,000. `gh run watch` polls every 3 seconds by default, about 1,200 requests an hour for each run being watched. Five
agents watching CI after a push use the whole allowance in under an hour, and a loop over `gh run list` does it faster.

The fix:

- **Watch with a long interval, once per run, with a timeout:**

  ```sh
  timeout 1020 gh run watch <run-id> --interval 60 --exit-status
  ```

  Sixty seconds is plenty for a CI run that takes minutes. Never poll `gh run list` in a loop.
- **Check the allowance** when something fails oddly: `gh api rate_limit` shows what's left and when it resets.
- **Let CI tell the agent instead of asking.** A webhook on the repository can deliver each result to the session
  that pushed the commit, with no polling at all: [CI results to the agent that pushed](ci-results.md).
- **Put the rule in the agents' shared instructions** (`AGENTS.md`), since every new session would otherwise start
  with the default.

## `pkill -f` can match your own shell

The trap: an agent stops the processes its tests started with something like `pkill -f fleetlayer-node`, and its own
command dies with them, or the tool call ends with no output.

Why: `-f` matches the pattern against each process's full command line. When an agent runs a command, its harness
usually starts a shell with the whole command as an argument (`bash -c '... pkill -f fleetlayer-node ...'`). That
shell's command line contains the pattern, so `pkill` kills it. `pkill` leaves out its own process, but not the shell
that started it.

The fix: wrap one character of the pattern in brackets.

```sh
pkill -f 'bin/[f]leetlayer-node'
```

As a regular expression, `[f]leetlayer-node` still matches `fleetlayer-node`, but the shell's command line now holds
the text `[f]leetlayer-node`, which doesn't match. Including part of the path (`bin/`) also keeps it to the binary you
mean.

Don't reach for `pkill -x fleetlayer-node` instead. It matches the process name exactly, so on a machine where the
node also runs as a service it stops that one too, and with it every session's link to the fleet. Match the path of
the copy your tests started.

## A test with its own HOME can break the real one

The trap: a test points `HOME` at a folder in `/tmp` and runs a real program there. Something leaks between the two
homes, and a reboot later the machine is broken. In one case, the sandbox moved `HOME` and every `XDG_*` folder, then
started a real Claude Code through a wrapper that set `HOME` back and left `XDG_DATA_HOME` in the sandbox. Claude
Code updated itself: it installed the new version under `XDG_DATA_HOME` (the sandbox) and pointed `~/.local/bin/claude`
(from `HOME`, the real one) at it. The next reboot emptied `/tmp`, and the machine had no `claude` at all.

The rules:

- **Move `HOME` and every `XDG_*` folder together, or none of them.** A program finds some files from one and some
  from the other.
- **Start children with a cleared environment** (`env -i`, then set what they need), so nothing like
  `CLAUDE_CONFIG_DIR` leaks in from yours.
- **Never run a real installer or a self-updating program inside the sandbox.** Put fakes first on `PATH`, or switch
  updates off (`DISABLE_AUTOUPDATER=1` for Claude Code).
- **Where Linux allows it, make the real home read-only for the test**, with user namespaces: `unshare --user
  --map-root-user --mount`, then `mount --rbind` the home onto itself and `mount -o remount,bind,ro` it, then `unshare
  --user --map-user=<your uid>` to drop back to your own user.
- **Check afterwards** that nothing in the real home links into the sandbox (`find ~ -lname '/tmp/*'`).

Better still, run such tests as a Unix user of their own, whose home is theirs to break.

## A Rust command line that panics when its output is cut off

The trap: `fleetlayer sessions | head -3` prints three lines and then "failed printing to stdout: Broken pipe", with a
panic. Rust ignores `SIGPIPE`, so a program whose reader has gone gets an error from every write, and `println!`
panics on it.

The fix is to print through a function that exits quietly on a broken pipe, and shadow `println!` and `print!` with it
for the whole crate:

```rust
pub(crate) fn to_stdout(args: std::fmt::Arguments) {
    use std::io::Write;
    if let Err(e) = std::io::stdout().lock().write_fmt(args) {
        if e.kind() == std::io::ErrorKind::BrokenPipe {
            std::process::exit(0);
        }
        let _ = writeln!(std::io::stderr(), "error writing to stdout: {e}");
        std::process::exit(1);
    }
}

macro_rules! println {
    () => { $crate::to_stdout(format_args!("\n")) };
    ($($arg:tt)*) => { $crate::to_stdout(format_args!("{}\n", format_args!($($arg)*))) };
}
```

Don't restore `SIGPIPE`'s default instead. It would also kill the program when a socket closes under it (a node
restarting while `fleetlayer mcp` talks to it), where an error the program can handle is what you want.

## Web pages under a strict content security policy

Fleetlayer's pages service sends a `Content-Security-Policy` with `style-src 'self'`, and scripts only from files. Two things trip over
that, or over the checks that go with it:

- **A library that adds its own `<style>` element is refused**, and shows unstyled. CodeMirror 6 does this (its line
  numbers end up stacked above the text). Mounted in a shadow root, it uses constructed style sheets instead
  (`adoptedStyleSheets`), which the policy allows, and the page's CSS custom properties still reach it. No
  `'unsafe-inline'` needed.
- **A check that wants an `Origin` header only works on a POST.** Browsers send no `Origin` with a same-origin GET, so
  a request checked like a form post (a token header plus `Origin`) is refused when it's a GET. Make every request that
  needs the check a POST.

## A service that keeps a process for each caller

The trap: a service keeps a process alive for a caller to come back to (Fleetlayer's node keeps a shared tool's
server for a few minutes after a session disconnects), filed under one entry per caller. When two of a caller's
connections end together, the second replaces the first's entry; the first's deadline then removes the second's, and
the second, finding its entry gone, thinks it was handed over and waits for good. On Fleetlayer's node, that kept
about a thousand files open in four hours.

The fix: give each kept process its own ID and channel. Being replaced closes the channel, so the old one ends; and a
process only ever removes its own entry. Count the service's open files in its health check too, so a leak like this
shows long before it hits the limit.

