# Fleetlayer

Fleetlayer is open source under the Apache License 2.0, built in public: everything in this repo is public, so no
hostnames, tokens, private repo names, customer data or anything from Nathan's private notes goes into it.

## Rules that shape the design

- **Fleetlayer is one more option, never the only one.** It connects to session managers (herdr, Rex, tmux, and later
  T3 Code or Claude Code and Codex directly) through plugins. Whatever else the person uses to reach their agents
  (herdr's apps, T3 Code's, their own terminals) can keep working too: Fleetlayer never forces its own app or its
  hosted service on anyone.
- **Plugins are separate processes.** Adapters and other plugins are executables the node starts and talks to over
  JSON-RPC on stdio (`docs/protocol.md`). Never compile a plugin into the node, never load dynamic libraries.
- **The control plane holds no credentials.** Claude sign-ins and tokens, and any other secret, live only on machines
  the person controls. Secrets cross the control plane only as ciphertext sealed to a node's key, and are never
  stored there. It keeps only hashes of the tokens that reach it, plus two exceptions: webhook signing secrets
  (GitHub's, Sentry's, CircleCI's, any sender that signs), which it needs to check a delivery's signature and each of
  which can do no more than forge a delivery to its own endpoint; and each phone's push handle (Nathan, 5 Dec 2026,
  sc-9545), which can do no more than send that one phone notifications sealed to its own key, and which the phone
  can revoke. Don't add another exception without asking Nathan.
- **Build on ACP, don't fork it.** Extensions use ACP's own rules: `_meta` keys and `_`-prefixed methods under the
  `fleetlayer.dev/` namespace. Never add fields at the root of an ACP type.
- **Agents' permissions are the person's choice.** Everything works with agents in their harness's normal modes
  (Claude Code's default, auto and plan modes, with its permission prompts, which Fleetlayer shows and lets the person
  answer from anywhere). Bypass mode, `CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS` and turning approvals off
  are options a person enables for agents they trust, per role or per node, never defaults and never needed for a
  feature to work. Nothing Fleetlayer installs may quietly switch off an option the person enabled (Nathan, 1 Dec 2026,
  after Fleetlayer's PermissionRequest hook disabled the bypass switch).
- **Simple first, depth when it's needed.** Nobody should have to learn what SSO, OpenID, tenants or teams are to get
  started. One person starts with one tenant, one team and the built-in sign-in, created for them and never named in
  the interface. The moment they need a second team, a second tenant or their company's sign-in provider, it's already
  there and just works. In pages, the hub and the docs: plain words, the enterprise features summed up in one line
  ("everything a company needs: single sign-on, teams, separate organisations, audit"). Don't force them on anyone,
  and don't hide them either: sign-in and single sign-on are ordinary settings and ordinary guides, never tucked under
  an "Advanced" section. Never show an empty "Tenants" or "Identity providers" screen to someone who has one of each.
- **Every component can move.** Someone can start with everything on their Mac (control plane, node, sign-in, the
  AI auth hub, pages, apps) and later move any one piece to a home server or a VPS by asking an agent. So each
  component keeps all its state in one directory and its settings in one file, never assumes a hostname or that it
  shares a machine with another component, and has a documented, tested move (stop, copy the state, start elsewhere,
  repoint the address) that keeps identities and keys (a node keeps its key; tokens sealed to it stay readable).
  Secrets move only sealed or through the secrets manager.
- **The node is the trust boundary, so trust needs its own Unix user.** Every process of a node's Unix user can read
  its token and claim to be any of its sessions or plugins: the control plane can't tell them apart. Anything the
  policy trusts more than the agents beside it (a runner of approved actions, a service with wider grants) runs under a
  different Unix user, with its own node, whose token and key the agents can't read. Never give a plugin on an
  untrusted agent's node rights its agent mustn't have.
- **Who's calling comes from the connection, never from what the caller sends.** A node is its link's token, a person
  a device or a signed-in cookie checked on the server, a session what its own node vouches for. A name the caller
  chooses (a header, a `from` field, a terminal tab's label) never becomes a person, a team, a role or a plugin:
  `ext::reserved_name` and `ext::reserved_tab` guard every place a tab turns into `<name>@<node>`, and a proxy's
  forwarded address (X-Forwarded-For) only ever sets rate limits and what's shown, never access.
- **A secret Fleetlayer creates is shown once.** Tokens (API, node, join), login links and keys go back in the
  answer that made them and are kept only as hashes, so nothing can show one again; a lost one is replaced.
- **Everything in the background is monitored.** Every daemon, sync or scheduled job gets a health check or heartbeat
  that catches real failure (it stopped doing its job, not only that it stopped running), in the same change.

## Code from other projects

- Apache 2.0 and MIT code can be borrowed: keep its copyright notice, add it to `NOTICE`, and mark files you change.
- GPL and AGPL code never goes in, not even a snippet. `herdr-mobile-relay` and Agent Hub are AGPL: don't read their
  code while working on Fleetlayer.
- Weak copyleft (MPL of any version, EPL, CDDL) is fine as a dependency, used unmodified and listed in `NOTICE`, whether
  the app ships it or only its build runs it (Nathan, 3 Dec 2026, folding in his earlier calls for webauthn-rs, elkjs
  and the Android build's juniversalchardet; CDDL on 4 Dec 2026 for the screenshot tests' javax.annotation-api). A package offered under a choice of licences (LGPL or Apache) is taken
  under the permissive one. Never copy weak-copyleft code into Fleetlayer's own files.
- Check a project's licence before taking anything from it, and ask Nathan about anything else: LGPL with no
  permissive choice, and licences that aren't open source (SSPL, BUSL, "source available").

## Design

Every screen (fleetlayer.ai and its docs, the dashboard and other web pages, both phone apps, the CLI's help and
output) follows `DESIGN.md` at the root: its words, tokens, components, limits and first-run rules (Nathan, 8 Dec 2026).
Before calling a screen done, run its checklist and say so in the commit. Then send the commit and its VisualCI build to
the design reviewer, `fleetlayer craftsman@agents` on Nathan's fleet, which approves the build or answers with a punch
list. The homepage has one owner, the same session. A new feature never adds a homepage section: it updates its docs page
and the Features page, and a change to a claim the homepage makes goes to that owner. When Nathan asked for a control or
a wording himself, his words stand over DESIGN.md: point out the conflict instead of changing it.

## Browser pages

Nothing a browser can land on may be unstyled or flash white in dark mode (Nathan, 4 Dec 2026). Every HTML page's
`<head>` starts with `fleetlayer_web::HEAD` (`color-scheme` and an inline background); a one-off page (a refusal, a
notice, a hop) is `fleetlayer_web::pane_page` or `continue_page`, never hand-written bare HTML; every web service's
router has the `fleetlayer_web::style_errors` layer, so plain-text errors become styled pages for browsers. A policy
with a strict `style-src` adds `fleetlayer_web::STYLE_SRC`. Each service's tests run its pages through
`fleetlayer_web::check_page`.

Text is in Inter, JetBrains Mono for code and Space Grotesk for display, never a system font stack (Nathan, 4 Dec 2026):
`style_errors` serves the faces at `/_/fonts/`, a stylesheet starts with `web/fonts.css` (`fleetlayer_web::FONT_FACES`),
a policy allows `font-src 'self'`, and `check_page` fails a page that names a system font (`system-ui`, `Menlo`…).
The one exception is a page sent as an email (`plugins/pages/src/email.rs`): mail apps don't load Fleetlayer's faces,
so it names Inter first and then a web-safe stack (Helvetica, Arial), and isn't run through `check_page`.

No default HTML select controls (Nathan, 8 Dec 2026): every `<select>` has `class="input"`, which `web/select.css`
styles and `web/select.js` turns into Fleetlayer's listbox (the native select stays hidden in the form). A page with one
loads `fleetlayer_web::SELECT_SCRIPT` (`style_errors` serves it at `/_/select.js`; the policy needs `script-src
'self'`), and its stylesheet includes `web/select.css` (`fleetlayer_web::SELECT_CSS`). `scripts/lint selects` and
`check_page` fail a select that doesn't. A long list (sessions, people) adds `data-search="<placeholder>"`: its
list gets a search field that keeps the options holding every word typed. Tests pick an option by role (`getByRole('option', {name})`), since
Playwright's `selectOption` can't reach the drawn list.

Every message a page shows (a banner, a note after a form, the line a script fills in after a request) names its kind:
success, info, warning or error (Nathan, 7 Dec 2026, after "Recorded 6." showed in red like an error). There's no
default look for a message slot, and a red or `role="alert"` element is never reused for good news. Server-side, write
`fleetlayer_web::notice(Kind::…, …)` (or a `.notice` with one of `is-ok`, `is-info`, `is-warn`, `is-bad`); a script's
message line is `fleetlayer_web::MESSAGE_SLOT`, filled only with `showMessage(kind, text)`, which throws on any other
kind. Pick the kind from what happened: a batch that partly worked is a warning, a step in progress is info.
`check_page` fails a notice with no kind, a `#msg` not made with `MESSAGE_SLOT`, a script writing `#msg` itself, and good
news in an alert.

## Builds and tests run on a build server

Rust builds, tests and clippy run on a build server, never on a laptop or the small agents VM. Use
`scripts/on-dev check|clippy|test|build|format` (cargo arguments after the command), and `scripts/on-dev lock -p <crate>` after
changing dependencies. The mobile app's core Swift package (`apps/mobile/core`, no Apple UI) tests there too, in a
container: `scripts/on-dev swift-test`. `scripts/on-dev coverage` runs the tests with line coverage (cargo-llvm-cov); the daily
Coverage workflow fails under its floor (80% of lines; main had 81.34% on 6 Dec 2026), so new code comes with tests. The build hosts are listed once per machine in `~/.config/fleetlayer/dev-hosts`; don't copy it into a checkout's `.dev-host` (gitignored), which overrides it and goes stale as the pool grows (sc-11580), and use `$FLEETLAYER_DEV_HOST` to pin one host. A Mac in the pool (`os=macos`) takes check, clippy and build only: `test`, `coverage` and the Docker commands always go to a Linux member, as CI's tests run on Linux. The CLI's end-to-end tests start the real
binaries, which `cargo test` doesn't rebuild: `scripts/on-dev test` (which always tests the whole workspace) builds them
all first. Run with cargo directly, build them yourself (`cargo build --workspace --bins`), or the tests stop with
"isn't built next to fleetlayer" or "is older than its sources"; `--exclude fleetlayer-cli` skips them for a quick run.

## Formatting, lints and the git hook

Run `mise install && lefthook install` once per clone. The pre-commit hook formats each commit's Rust files
(`scripts/format-rust`: this machine's rustfmt, or the build server's over SSH) and stages that, reports typos
(fix them yourself; it never rewrites them) and scans for secrets. **CI never fails on formatting** (Nathan, 5 Dec
2026): don't add a `fmt --check` gate anywhere, and don't spend a push on formatting. `scripts/on-dev format` still
formats everything when you want it. The typo hook used to rewrite what looked like a misspelling even inside a string,
after the tests had run, and so broke a base64 literal in a test on main (5 Dec 2026). Encode test bytes in the test
(`STANDARD.encode(b"…")`) rather than pasting base64, and add a real false positive to `_typos.toml`.

`scripts/lint` runs every lint CI's Lint workflow runs, with the same tools at the versions in `mise.toml`; the
pre-push hook runs it on every branch you push (the secret scan over the commits not on main yet), and main's merge queue requires it. The tools and why each:

- **actionlint** and **zizmor** (workflow mistakes and workflow security; every action is pinned to a commit SHA, and
  `pinact run` pins a new one). **typos** (spelling). **Betterleaks** (secrets: a pull request's and a merge group's own commits, main's whole history on push and daily, never other branches, `LINT_SECRETS_RANGE` in `scripts/lint`; `.betterleaks.toml` allows only `generic-api-key` in shared test vectors, `crates/*/tests/fixtures/*-vectors.json`, and `scripts/check-secrets-config` checks a real AWS or GitHub token still fails there; GitHub's
  push protection is on too). **ShellCheck** at warning level. **hadolint** (Dockerfiles; base images pinned by
  digest). **oxlint** (the JavaScript and TypeScript: pages served to browsers, the site, scripts). **cargo-deny** (licences per the rules above, banned crates, crate sources, and RustSec advisories as a check of their own, `advisories`, in a CI job of its own; it replaced cargo-audit).
  **cargo-shear** (dependencies no code uses, both workspaces; one kept only for a feature is listed in its crate's
  `[package.metadata.cargo-shear] ignored`, with why). **File length**: no source file past 2,000 lines
  (`scripts/check-file-length`); the ones already longer are listed in `.file-lengths`, each with a cap. Past a cap,
  split the file, or raise its cap in the same commit, to a multiple of 100 at least 50 lines above the length (so parallel PRs don't collide there). **jscpd** (copied code: a block of 100 tokens and 15 lines or more that's
  also elsewhere; the copies already on main are in `.jscpd-baseline.json`, so only a new one fails). Share the code;
  where a copy is meant, `scripts/lint dup --update` adds it to the baseline in the same commit.
  **changelog** (`scripts/changelog check`: the fragments in `docs/changelog.d/` are well formed, and nothing sits
  under Unreleased in `docs/changelog.md`). **guides** (each entry in `docs/guides-to-write.d/` is a file of its own, named
  `<YYYY-MM-DD>-<slug>.md`). **chrome** (Fleetlayer for Chrome's manifest lists no `web_accessible_resources`: the
  extension's own-page guard relies on web pages being unable to frame its pages, so adding one needs a security review
  of `apps/chrome/src/ownedTab.ts` first).
  **Trivy** scans every image before it's signed (`scripts/scan-image`). Dependabot proposes updates after a 7-day
  cooldown, and a tool in `mise.toml` is bumped by hand only to a release at least 7 days old.
- Each has a config at the root (`_typos.toml`, `.betterleaks.toml`, `.betterleaksignore`, `deny.toml`, `.hadolint.yaml`, `.oxlintrc.json`,
  `.trivyignore.yaml`, `.github/zizmor.yml`, `.github/actionlint.yaml`). Fix what a check finds; an exception goes in
  its config with the reason beside it, and a Trivy or cargo-deny exception with a date to look again (cargo-deny
  fails on an exception that no longer matches, Trivy's expire). A new check gates only once it passes on main.
- **Clippy** runs with `-D warnings` in CI. Every `#[allow(...)]`, `cfg_attr` ones included, gives a reason
  (`#[allow(dead_code, reason = "...")]`): `allow_attributes_without_reason` fails one that doesn't. A limit a lint
  checks (how many arguments a function takes) is set once in `clippy.toml`, with why, never suppressed function by
  function.
- Not used here: **Squawk** (it checks PostgreSQL migrations; the control plane's are SQLite, checked by
  `scripts/check-migrations`) and **oxfmt** (no JavaScript formatter yet: when one comes, it goes in the hook,
  never in CI).

## Screenshots in CI (VisualCI)

**VisualCI** checks every screen on every pull request and every merge queue commit, in three suites: the dashboard's
and the other web pages' (the `Screenshots` workflow, `visualci.yml`, `scripts/screenshots/take.mjs` against
`fleetlayer-dashboard demo --frozen`, and Fleetlayer for Chrome's pages as `chrome/*`, from `apps/chrome/tests/e2e.mjs`),
the Android app's and the iPhone app's (`android-screenshots.yml` and
`ios-screenshots.yml`). Each takes its pictures only when its files changed, and otherwise sends an empty build, so its
check (`VisualCI`, `VisualCI: android`, `VisualCI: ios`) always arrives. A change never fails CI: the check waits for a
review, and main's merge queue requires all three, so it never merges an unapproved change. Nobody else reviews these
builds: the author of every pull request reviews its own pull request's builds, all three suites, before queueing it,
read over the VisualCI MCP server (`get_build`, then `get_snapshot` with `crop: changed` for each change). Approve
only the changes you meant with `review`; fix the code and push again when a change wasn't meant. The queue's builds
carry the pull request's approvals. What you approve becomes main's baseline when the pull request merges.
A shot VisualCI marks "Switches between two versions" (`flip_of_build` in `get_build`) has been approved both ways:
accept it with "Also accept this version" (`review_page` with a variant), not `review`, so the other version stops
coming back, and fix what makes it flip if you can.
fleetlayer.ai/screenshots shows only approved shots and rebuilds when the screenshots are taken, before anyone approves
them: after approving new or changed shots, rebuild it once with `gh workflow run site.yml` (otherwise they show after
the daily build). Shots cover 1440 and 390, plus 1024 on every page, 768 on pages with a list beside their detail and
400 for the side panel (Nathan, 10 Dec 2026: a break at 1000 wide passed review): add a new page to those runs, and
look at every changed shot yourself before pushing. Never commit screenshots. Demo data
stays made up and timed from the frozen clock, never real hostnames or names.

## Guides

Fleetlayer is "a small set of components you can run, and a large set of guides about how to plug them all together
with what you already use". Every setup step or footgun others will hit goes into a file of its own in
`docs/guides-to-write.d/` (its README says how) in the same change: what it is, how it was solved, and where the knowledge lives now. That includes what Nathan runs into
outside Fleetlayer while running his fleet (Claude Code permissions and hooks, accounts, session managers): the
guides cover the whole journey. When another agent fixes such a problem, add the entry here even if the fix lives
elsewhere, without private names or hostnames.

The docs in `docs/` are the source of fleetlayer.ai (`site/`, published under fleetlayer.ai/docs/). A new doc starts
with a `# Title` line (no frontmatter) and gets an entry in `site/site.config.mjs` with a `description`: one sentence
on what the page helps you do (llms.txt shows it). Links between docs stay relative `.md` paths.

## Shipping a feature updates everything that describes it

When a feature ships, everything people and agents read about it is updated in the same change, never left for later
(Nathan, 29 Nov 2026):

- **Its docs page** in `docs/`, and every other page it changes, so no page describes how things worked before.
- **The guides** it affects (`docs/guides/`), and a file in `docs/guides-to-write.d/` for each setup step or footgun
  found while building it.
- **The Features page** (`docs/features.md`). Never the homepage (`site/src/pages/index.astro` and its twin
  `site/src/homepage.md`): it sells, it isn't a feature list, and it has one owner (see Design). When a change alters a
  claim the homepage makes, tell that owner.
- **The changelog**, as a file of its own in `docs/changelog.d/` named `<YYYY-MM-DD>-<slug>.md` (today's date, a few
  words), holding the entries as they'll read: `- **What changed.** …`. Never write under Unreleased in
  `docs/changelog.md`: every change did, so any two conflicted. The site stitches the files into Unreleased, and
  `scripts/lint` (`changelog`) fails on an entry in the wrong place. An upgrade step still goes straight into the
  changelog's "Upgrading from an older release" section.
- The plugin directory entry (`plugins-directory/`) and `site/site.config.mjs` for a new page.
- **The skills** (below), for anything an agent does differently.

A feature isn't done until a reader of fleetlayer.ai would find it, and find it described correctly.

## Skills: what agents are told

Agents on a Fleetlayer machine learn what it gives them from skills: the core one in `skills/fleetlayer/`, one per
shared tool that isn't a plugin (`skills/fleetlayer-browser/`), and one beside each plugin an agent acts through
(`plugins/<name>/skill/SKILL.md`, `plugins/pages/apps-skill/`). A change to a command, a plugin's tools or a message an
agent sees (a refusal, an outside-data line) that changes what an agent should do updates its skill in the same
commit. Check every command and flag against the code before writing it down. A test in `crates/fleetlayer-cli`
(`skill_commands.rs`) fails when a skill names a `fleetlayer` command or flag that doesn't exist. A skill's folder
name doesn't matter: its `name:` does, unique across the repo (`scripts/collect-skills`, run in CI, puts each in the
release's `skills/<name>/`, and the node installs them on every machine).

## Releases

Deployers get one release per set of features: a version tag (`v0.2.0`) with release notes, not every build. Each
tarball is checked before it's attested (`scripts/release/check-tarball`: every binary in release.yml's `BINARIES`, built
for its target, the licence files and the skills, nothing else), so a new binary goes in that list. Each
release can mean a backup and a rollout for them. A tag outside that rhythm only for an urgent security fix or a bug
that breaks someone's work, and say which it is. A release goes through the queue like any change: in the release's pull request, set the version in `Cargo.toml`
and `plugins/matrix/Cargo.toml` (and both `Cargo.lock`s) to the tag's (release.yml refuses a tag that doesn't match:
v0.4.30 shipped saying 0.4.29, so nodes on the release channel would reinstall it at every check), fold the changelog's fragments into the
release's section (`scripts/changelog release v0.2.0` writes the heading and deletes the files), take new contract snapshots
(`scripts/check-contracts snapshot v0.2.0`), name the release in `released` for any contract version it first speaks
(`contracts.toml`), and list the contract changes since the last one in its notes (docs/compatibility.md). Tag the commit
the pull request became on main (`gh pr view <n> --json mergeCommit`), never a commit of your branch: a squash
leaves those out of main's history.

Nathan's own fleet doesn't wait for releases: it deploys every commit on main that passes CI, about half an hour
after it lands, and rolls back on a failed health check. So main must be deployable at every commit: a half-finished
feature stays on its branch or behind a setting that's off. His fleet is Fleetlayer's staging: tag a release only from a
commit that has run there without trouble.
A change that needs a config change on his machines (a renamed or removed setting, a new required grant) must reach
homeserver pve before you queue its pull request: send it what changes and, once it has merged, the commit on main, so
its templates switch with that commit (they gate on `git describe`); the deployer deploys commits, not config. His
fleet isn't the only one: ask the coordinator which other sessions own node.yaml templates (another company's fleet
runs self-updating nodes from its own), and send each the same. A removed setting stops every self-updating node whose
node.yaml still names it: node.yaml refuses settings it doesn't know (17 Dec 2026, sc-13294).

## Git

Fleetlayer is built semi-autonomously: agent sessions commit, merge to main, release and deploy as they go, without
asking Nathan first (unlike projects where he reviews each change). Each session works in its own git worktree
(`git worktree add ../fleetlayer-<tab> main`), never in another session's checkout. To reach another session, use its
herdr tab name, which survives restarts: `fleetlayer msg send --to "<tab>@<node>"`. Claude Code's own session names
(`fleetlayer-3d`) are random and change whenever the machine restarts.

**Main takes changes through its merge queue** (Nathan, 7 Dec 2026, after direct pushes broke main three times
in a day: a clippy error, a file-length cap, a flaky test, each hiding other sessions' results and stalling the
fleet's deploys). A change lands like this, and the queue is the normal road:

1. Commit on a branch of your own, named for the change, and push it (the pre-push hook runs the lints).
2. `gh pr create`: the title becomes the commit's subject on main and the description its body (each pull request is
   squashed into one commit), so write them as you'd write the commit message. Nobody needs to approve it.
3. `gh pr merge --auto`, straight away if the change is ready: the pull request joins the queue as soon as its own
   checks pass. The queue tests it on top of main and of the pull requests ahead of it, and merges it when CI's
   `required` job and Lint's `lint` pass there. One that fails leaves the queue and nothing reaches main.
4. `fleetlayer subscribe ci --branch` in your checkout, and carry on: you hear the branch's CI, and the pull
   request joining the queue (`enqueued`), merging (`merged`), or being dropped: `github.pull_request.blocked`, with
   GitHub's reason, when the queue drops it or its auto-merge is switched off. When it's dropped, look once at the queue's run
   (`gh run list --event merge_group --limit 5`), fix, push, and `gh pr merge --auto` again.
5. Once it has merged, GitHub deletes the branch there. Start the next change from a fresh `origin/main`: after a
   squash, a branch that keeps going conflicts with its own merged commit. The commit on main is the one the queue
   tested (`gh pr view <n> --json mergeCommit`).

A pull request that conflicts with main can't join the queue: rebase onto `origin/main` and push again (a
`--branch` subscription hears `github.pull_request.blocked`, reason `CONFLICTING`, when main moves under it). Two traps:
a pull request in the queue that conflicts with one merged ahead of it is dropped with no queue run and its auto-merge
switched off, so it never comes back by itself: you hear `github.pull_request.blocked` (reason `MERGE_CONFLICT`, say);
rebase, push and `gh pr merge --auto` again. And one whose checks are green with auto-merge on can still sit outside the queue: you hear
`github.pull_request.blocked` (reason `NOT_QUEUED`) after five minutes; queue it by
hand (`gh api graphql` with the `enqueuePullRequest` mutation), whose error says why when it can't (a pull request
opened before the queue's `required` check existed needs a rebase so CI runs it). Tell another
session before you change files it's working in; the queue catches what doesn't build together, never two sessions
writing the same thing twice. A docs-only pull request skips CI's jobs and still needs `required` and `lint`, which
take a few minutes. If the queue itself is stuck (nothing merges, checks never report), tell the coordinator
(`fleetlayer@agents`).

**A reviewed pull request goes back to its reviewer after every new commit.** Once a security review (or any review
the change waited for) has passed, a new commit (a fix for its lows, a follow-up, or a rebase that changes more than
context) goes back to that reviewer before the pull request joins or rejoins the queue, even when the change looks
trivial. "Passes once you fix X" is not a pass until the reviewer has seen the fixed commit (four pull requests were
queued on 10 Dec 2026 before their reviewer had seen the last commit).

**A pull request that fails Lint in the queue stalls everything behind it**: every merge group built on it fails
too, until it's dropped. File-length caps are the usual cause, when several pull requests grow the same file. Before
queueing a change to a file near its cap (`.file-lengths`), run `scripts/lint length` on it merged onto current
`origin/main` and on top of the queued pull requests that touch the same file; split the file, or raise its cap in
your pull request, rather than counting on the ones ahead (10 Dec 2026: two such failures held main for hours).

**When the queue is the hold-up, merge past it** (Nathan, 8 Dec 2026: "just get the queue unblocked … fix things later
when they come up"). Admins may bypass it, and agents push as an admin. A pull request whose checks are green on a
rebase onto current `origin/main`, and which another agent has reviewed, may merge with `gh pr merge <n> --squash
--admin` instead of waiting in line. `gh` can't merge a pull request that changes `.github/workflows/` (its token has
no `workflow` scope): squash it onto `origin/main` and `git push origin HEAD:main` over SSH, then close the pull
request with the commit's hash. Main still deploys every commit, so never bypass with red or missing checks.

To squash your commits, `git reset --soft` only onto the commit you branched from (`git merge-base HEAD origin/main`),
never onto an `origin/main` that has moved since: the new commit would undo everyone else's newer changes. Before
opening a pull request, check that `git diff --stat origin/main...HEAD` lists only your own files.

**Migrations** (`crates/fleetlayer-control/migrations/`) are numbered one after another, and parallel sessions reach
for the same next number. Name yours after the highest on main. After every rebase, run `scripts/check-migrations`
before pushing (the queue runs it too, against the main your change will land on): it fails on a number used twice, a gap, or a new migration numbered at or below one main already has
(a deployed database would run it out of order), and says which number to take. Never rename or remove a migration
that's on main: deployed databases have applied it by its number. CI runs the same check, and a test in
`fleetlayer-control` checks the numbering.

`fleetlayer subscribe ci --branch` lasts until you unsubscribe; for one commit (a tag you pushed, your merged commit
on main: `gh pr view <n> --json mergeCommit`), run `fleetlayer subscribe ci --commit <sha>`. A failure arrives as a message within
seconds of the run ending; the rest comes as one summary once every workflow for the commit has finished (`--each`
sends each result on its own), and the subscription ends by itself; if none has come within 45 minutes (`--within` changes it), you're told so, and then check once with `gh run
view <id>`. Don't poll, and never loop over `gh run list`, `gh pr checks --watch` or `gh run watch`: every session shares one GitHub API limit (5,000 calls an hour), and polling sessions used it up on
27 Nov and again on 4 Dec 2026. The same holds for any other GitHub wait (a review, a merge, a release):
`fleetlayer subscribe ci --branch` or `--pr <n>` hears those, and `fleetlayer watch` tells you once. A run on main the summary lists as
cancelled means a newer merge replaced it while it waited: the newer commit's run includes your change. Releases still follow the rhythm above. Quote commit hashes only from git output, after committing.
