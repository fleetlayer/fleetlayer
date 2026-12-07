# Guides to write, until 8 December 2026

Every entry written while this was one file, docs/guides-to-write.md. New entries go in files of their own
beside this one (README.md says how).

- **An agent's parallel tool calls race in Playwright MCP.** Claude Code sends a turn's tool calls together, and
  Playwright MCP runs them concurrently, so a call that depends on another's tab (show the tab, type into it) can run
  before the navigation it was sent with has picked or opened its tab. Seen as `browser_focus` bringing an earlier
  `about:blank` tab to the front while the page stayed behind it. Fix: whatever sits between the agent and Playwright
  MCP makes calls that depend on the current tab wait until the caller's earlier calls have answered (with a time
  limit), rather than telling agents to send them one per turn. Where it lives: `crates/fleetlayer-node/src/tools_calls.rs`;
  written up in `docs/guides/browser.md` and the `fleetlayer-browser` skill.

- **A new Claude Code session starts on its default sign-in, whatever the rotator would choose.** With several
  accounts and a rotator that moves sessions as accounts fill, a session started fresh or resumed still makes its first
  request on Claude Code's own sign-in (`~/.claude`), and when that account is spent the first turn stops on the
  usage-limit menu (Stop / Wait until … / Add funds) before the rotator ever runs; a session already sitting on the menu
  isn't moved either, because nothing makes another request. Fix: pick the account before the process starts and pass
  it in its environment (`CLAUDE_SECURESTORAGE_CONFIG_DIR=<slot>`, only that: `CLAUDE_CONFIG_DIR` would move its
  transcripts and settings too, so it couldn't resume elsewhere), and treat the menu on screen as proof the account is
  spent: close the session and resume it by ID on another. Never answer "Add funds" automatically. Where it lives:
  `crates/fleetlayer-node/src/accounts.rs`, `plugins/ai-auth/src/coordinator/pick.rs`; written up in
  `docs/guides/ai-accounts.md` ("Use the accounts") and `docs/harnesses.md`.

- **An iOS share extension that sends as the app.** The extension can't read the app's files or Keychain, so the app
  leaves the sessions (a file) and a copy of each token (an App Group used as a Keychain access group) in an App Group,
  and donates opened sessions as `INSendMessageIntent`s for the share sheet's top row. Footguns: xcodebuild's automatic
  signing turns on App Groups but never creates or assigns the group, so the build fails on a profile mismatch until
  it's registered and ticked on both IDs in the developer portal; a command-line `PRODUCT_BUNDLE_IDENTIFIER` reaches
  the extension too; a `keychain-access-groups` entitlement would move the app's default Keychain group and lose its
  saved items. Where it lives: `apps/mobile/iosApp/project.yml`, `iosShare/`, `shared/.../app/ShareIn.kt`.
  Written: `docs/guides/phone-app.md` ("Sharing a screenshot straight to a session").
- **Codex 0.172 runs its agent in a shared daemon, and that changes everything around it.** A plain `codex` TUI is a
  client of a per-user app-server daemon (`$CODEX_HOME/app-server-control/app-server-control.sock`, WebSocket JSON-RPC
  over the Unix socket), so a second client can follow and drive the person's threads: subscribe with `thread/resume`
  (a fresh thread can't be resumed until it has a rollout, which naming it writes), answer approvals sent to every
  client (the first answer wins, so never answer a request you don't understand, such as a token refresh), and start
  or steer turns. Footguns: any `-c` flag other than `features.*` makes the TUI run embedded, where nothing else can
  reach it (so per-session MCP servers go into a thread made through the daemon, then `codex resume <id>`); the daemon
  starts MCP servers and hooks without the tab's environment, so a server needs its session named in its config, and
  herdr's Codex integration (a SessionStart hook reading `HERDR_PANE_ID`) can't report which thread a pane shows;
  every new TUI stops at "hooks need review" until a hook is trusted once; the daemon keeps threads loaded after their
  TUI closes; `codex app-server proxy` relays raw bytes, so a client must speak WebSocket itself. Where it lives:
  `plugins/harness/src/codex.rs`, `docs/harnesses.md` (Codex), `plugins/harness/e2e/codex/run`.
  Written: `docs/harnesses.md`.
- **Giving every machine the same Codex sign-in.** Only an OpenAI API key or a Codex access token (Business and
  Enterprise workspaces, chatgpt.com/admin/access-tokens, 1 to 90 days) can be shared: a ChatGPT sign-in's refresh
  token is single-use (`refresh_token_reused` on the other machines). `codex login --with-api-key` and
  `--with-access-token` read the secret from stdin into Codex's own storage, but a running daemon doesn't notice (its
  `account/read` doesn't change) until it restarts; an idle TUI reconnects to a restarted daemon by itself
  ("Reconnecting to server…"). Solved by the AI auth hub's Codex section, opt-in per machine (`codex: true`). Where it
  lives: `plugins/ai-auth/src/codex.rs`, `docs/plugins/ai-auth.md` (Codex sign-ins), the
  harness plugin's `watch_codex_signin`.
  Written: `docs/plugins/ai-auth.md`.
- **Codex keeps a thread's MCP servers only while its daemon runs.** A thread made with `thread/start` and
  `config.mcp_servers` loses the server once the daemon restarts (the config isn't in the rollout), and `codex
  resume <id>` can't add one (any `-c` other than `features.*` takes the TUI off the daemon). `thread/resume` with
  `config.mcp_servers`, sent by another client before the TUI's `codex resume <id>`, adds it, whether the thread is
  still loaded or read back from its rollout, and the daemon starts the server at once (an MCP server that never
  answers `initialize` makes that resume hang). A second footgun for WebSocket clients: a tokio-tungstenite writer
  task notices a closed connection only on its next send, so check the reader's end too, or a client keeps calling a
  daemon that's gone. Where it lives: `plugins/harness/src/codex.rs` (`give_mcp`, `Client::is_closed`),
  `crates/fleetlayer-node/src/start.rs` (`create`), `plugins/harness/e2e/codex/check.py`.
  Written: `docs/guides/harness-integration.md`.
- **Codex's subagents are threads of their own.** `spawn_agent` (the `multi_agent_v1` tool namespace in 0.172) makes
  a child thread with its own rollout, whose first line names `parent_thread_id` (and `session_id` is the parent's);
  the parent's rollout records the spawn as an `item_completed` `CollabAgentToolCall` with `receiver_thread_ids`,
  `receiver_agents` (nicknames) and the task as `prompt`. The daemon also loads each child, and short-lived
  `ephemeral` title threads, beside the person's: a client that lists every loaded thread shows them all as sessions.
  `thread/list` with `sourceKinds: ["subAgentThreadSpawn"]` finds children too, but needs the daemon. A child's
  approval reaches clients with the child's `threadId`. Agent IDs are UUIDs, so anything that expects hex-only agent
  IDs (Claude Code's) drops them. Where it lives: `plugins/harness/src/codex.rs` (`spawned`, `child`),
  `plugins/harness/e2e/codex/check.py`, `plugins/harness/e2e/fake-model.py` (`SPAWN:`).
  Written: `docs/guides/harness-integration.md`.
- **Answering OpenCode's prompts from a plugin.** OpenCode 1.19's plugin `client` has
  `postSessionIdPermissionsPermissionId({path: {id, permissionID}, body: {response: "once"|"always"|"reject"}})`,
  which answers a permission prompt as the TUI does, but nothing for its questions (`question.asked`), and the TUI runs
  no HTTP server a plugin could call (the plugin's `serverUrl` refuses connections). Where it lives:
  `plugins/harness/shims/opencode.js`, `plugins/harness/e2e/opencode/`.
  Written: `docs/guides/harness-integration.md`.
- **Gemini CLI's queue lives only in its terminal.** In Gemini CLI 0.71, a message typed while it works is shown under
  "Queued (press ↑ to edit):" and run, one turn each, when it's idle. No hook fires when it's queued (`BeforeAgent`,
  with the `prompt`, comes only when it runs) and nothing reaches its chat file before then, so nothing outside the
  terminal can list it; only reading the screen could. A quirk when driving it in tests: the first message typed after
  it starts can be swallowed even once its prompt shows, so send a warm-up message first. Where it lives:
  `docs/harnesses.md` (the Gemini CLI row).
  Written: `docs/harnesses.md`.
- **OpenCode has no queue events.** In OpenCode 1.19 a message typed (or sent through its API) while a session works
  becomes a user message at once (`message.updated`, role user), and when the turn ends the next answer's `parentID`
  is the newest of them: every one waiting is taken in together. A plugin finds the queue by keeping the user messages
  first seen while the session is busy (OpenCode sends a message again as it changes, so only a first sighting counts),
  with their text from `message.part.updated`, and dropping them when an answer starts on one of them or the session
  goes idle. Where it lives: `plugins/harness/shims/opencode.js`, `plugins/harness/e2e/opencode/`.
  Written: `docs/guides/harness-integration.md`.
- **Codex has two queues that don't see each other.** Its daemon keeps a queue per thread (`thread/queue/add|list|
  update|reorder|delete|start`, `thread/queue/changed` carrying only the thread ID; experimental API, not in the
  generated schema; `add` needs a `clientUserMessageId`, `update` gives the item a new ID, `start` is refused while a
  turn runs), which runs in order after the turn. Its TUI's Tab queue is the TUI's alone: no client sees it, and the
  TUI doesn't draw the daemon's queue. Sending a queued item now without losing or doubling it: delete it first (a
  `deleted: false` means the daemon already started it), then steer; if the steer fails because the turn ended, start
  a turn with it; if that fails too, add it back and reorder it to the head. Where it lives: `plugins/harness/src/codex.rs`
  (`send_now`), `docs/harnesses.md`, `plugins/harness/e2e/codex/check.py`.
  Written: `docs/harnesses.md`.
- **pi's session file is a tree, and its MCP servers get a minimal environment.** Every pi entry names its parent;
  `/tree` and forks leave the abandoned branch in the same file, and pi reads the session as the path from the last
  entry back to the root. Reading the file top to bottom mixes the branches. pi starts an MCP server registered by an
  extension with only a minimal environment, so variables the server needs (Fleetlayer's session address and node
  socket) are passed on in its `env`. A test fake model must not answer a tool call to a request that offers no tools
  (pi's compaction summary), or the compaction fails. Where it lives: `plugins/harness/src/transcript.rs`
  (`from_pi_entries`), `crates/fleetlayer-node/src/start.rs` (`pi_mcp_args`), `plugins/harness/e2e/fake-model.py`.
  Written: `docs/guides/harness-integration.md`.
- **pi moved package, and its dialogs can be answered from outside.** pi 1.x is `@earendil-works/pi-coding-agent`;
  `@mariozechner/pi-coding-agent` stopped at 0.73, so reading the old package's docs gives the wrong API. pi gives
  every extension one shared `ctx.ui` object, and its dialogs (`select`, `confirm`, `input`) take an `AbortSignal`, so
  an extension can wrap them to see another extension's choices and answer for the person (`ui_prompt_start` alone
  carries only the kind and title). A person's message as their own user message is `pi.sendUserMessage(content)`,
  with `deliverAs: "steer"` while pi works and image parts for pictures. Footgun for test extensions: a command named
  like a built-in (`/name`) is skipped. Where it lives: `plugins/harness/shims/pi.ts`, `plugins/harness/e2e/pi/run`,
  `docs/harnesses.md`.
  Written: `docs/harnesses.md`.
- **An app built for one harness breaks on the others.** A phone app or dashboard written against Claude Code offers
  Stop, Edit, Send now, pictures and prompt answers on every session, and gates new features on a node's version;
  pointed at pi, Codex or Gemini CLI, buttons fail or messages wait forever. Solved by `meta.capabilities` on every
  session: what Fleetlayer can do with it, worked out by the node from the harness plugin's declaration, the session
  manager's role and the node's config, and checked by the node's own acts too. Apps read it, never the harness name
  or version. Where it lives: `docs/protocol.md` ("What a session can do"), `crates/fleetlayer-node/src/capabilities.rs`.
  Written: `docs/harnesses.md`.
- **Agents don't know what Fleetlayer gives them.** Without being told, an agent doesn't know it can message other
  sessions, start or resume them, use a shared browser or a laptop's folders, or what an outside-data line or a held
  call means. Solved with skills (`skills/fleetlayer/`, `skills/fleetlayer-browser/`, `plugins/shared-folders/skill/`,
  `plugins/ai-auth/skill/`, `plugins/cookies/skill/`, the pages and apps skills) and a short block for the person's global
  instructions. Claude Code reads skills from `~/.claude/skills/<name>/`, Codex from `~/.agents/skills/<name>/`, and
  Codex's global instructions are `~/.codex/AGENTS.md` (`$CODEX_HOME`). `fleetlayer me` (v0.3.9) lists what a
  session may use, so neither the skills nor the instructions keep a list that goes stale. Written:
  `docs/guides/agents-know-fleetlayer.md`. The node installs the skills itself from v0.3.9 (`crates/fleetlayer-node/src/skills.rs`,
  release tarballs' `skills/` from `scripts/collect-skills`), never over a folder a person made.
- **Giving every agent an MCP server without touching its config.** Each harness takes a server for one session
  differently, and most keep nothing across a resume: Claude Code `--mcp-config '<json>'` (added to the person's
  servers; a `--resume` must pass it again), Codex `-c mcp_servers.<name>.command="…"` and `.args=[…]` (TOML values,
  again on `codex resume`; Codex passes a stdio server only HOME, PATH, USER and a few others, so `.env_vars=[…]`
  names what the server needs, `XDG_RUNTIME_DIR` included, and its 60-second `tool_timeout_sec` is too short for
  slow tools), OpenCode only through the `OPENCODE_CONFIG_CONTENT` environment variable, pi (1.x, MCP
  built in) through an extension file passed with `-e`, oh-my-pi through `--plugin-dir` with a `.mcp.json`; Gemini CLI
  and Cursor's CLI have no per-session way (Gemini's settings-path variables skip files not owned by root). Claude Code
  defers MCP tools by default: the model sees only their names and the server's `instructions` (at most 4,096
  characters), so the instructions say what each tool is for. It shows the model only a result's `content` text, and
  writes a result over 50,000 characters to a file. Claude Code's channels (an MCP server pushing a message into the
  session, `notifications/claude/channel`) need `--dangerously-load-development-channels` with an interactive
  confirmation for any server not on Anthropic's allowlist, so Fleetlayer doesn't deliver messages through them yet.
  Where it lives: `crates/fleetlayer-node/src/start.rs` (`mcp_args`), `docs/mcp.md`, `docs/harnesses.md`.
  Written: `docs/harnesses.md`.
- **One phone app for agents on many machines.** herdr's phone relay reaches the one herdr on its machine, so agents
  on a laptop, a server and a VPS meant a relay to install, pair and keep running on each. Solved with the herdr-fleet
  plugin, which serves herdr's own socket API for every herdr in the fleet (other machines as workspaces from `w1000`)
  plus a HERDR_BIN shim, so the relay runs unchanged with three environment variables. To find what the relay really
  calls, without reading its code (it's AGPL), a logging HERDR_BIN wrapper and a socket proxy that log method names,
  parameter keys and pane IDs only, never content: at rest it reads the whole history (`pane.read`,
  `recent_unwrapped`, 10,000 lines, ANSI) of every working agent about every seven seconds, keeps one lifecycle
  subscription open, and reorders workspaces with `tab.move` and `workspace.move_block` on start. herdr's
  `terminal.scrollback` comes back at the pane's width whatever the observer's size, so a 20 by 5 observer reads
  history at a seventeenth of the frame traffic. Written: `docs/guides/phone.md`, `docs/plugins/herdr-fleet.md`. The relay's
  Conversation view reads Claude Code transcripts from disk, and `HERDR_CLAUDE_CONFIG_DIRS` adds folders to look in:
  herdr-fleet copies other machines' transcripts into one laid out like `~/.claude` (`link/transcript_read`).
- **An MCP gateway's token is a key to everything, and agents held it.** An MCP server that holds sign-ins for many
  services (Executor) is usually added to each agent with a bearer token in its own config, so every agent, and
  anything that steers one, can send email as the person, and there's no per-call record of who did what. Solved by
  the MCP gate (v0.3.13): the token moves to a node of its own Unix user, which shares the server (`url:` +
  `bearer_file:`), checks each call with the policy (`check_calls`, verb `call`, Executor paths named through
  `call_targets: {call: ["/calls/*/path"]}`), holds calls that send or delete for an approval bound to their arguments
  (`for: once`), audits every call with its caller, and redacts delivered secrets both ways. Footguns met on the way:
  a program tool (`execute`, Playwright's run-code) can't be checked call by call, so deny it or ask for it once; a
  call whose arguments lack what a rule names must be refused, not passed as the bare tool name; polling an approval
  must not write the audit log every five seconds (a `peek` that records nothing); serde_json's key order depends on a
  feature any crate in the build can turn on, so an arguments hash sorts keys itself; old agent tokens must be revoked
  or they're a way around the gate. Self-hosted Executor already signs people in over OIDC (`SSO_DISCOVERY_URL` and
  friends) but needs a verified email for a new account, which Fleetlayer's sign-in gives with the `email` scope.
  Written: `docs/guides/executor.md`, `docs/access-control.md` ("The MCP gate"), the `fleetlayer` skill.
- **A GitHub organization can't be created from the CLI or the API on github.com.** `POST /admin/organizations`
  exists only on GitHub Enterprise Server (it answers 404 on github.com, whatever the token's scopes). An agent can
  create repos with `gh repo create <org>/<name>`, but a person makes the organization once in the web UI
  (github.com/account/organizations/new). Where it matters: any guide that has an agent set up a new project's org.
  Written: `docs/guides/agents-building-software.md`.
- **On macOS the node must run as a per-user LaunchAgent.** Writing Claude Code's keychain item needs the login
  keychain unlocked: a LaunchDaemon, or an SSH session on a Mac whose keychain is locked, fails with "User
  interaction is not allowed". Where it lives: `docs/plugins/ai-auth.md`.
  Written: `docs/guides/node-services.md`, `docs/guides/ai-accounts.md`.
- **Driving your own signed-in browser from an agent on another machine.** Written: `docs/guides/browser.md`. Playwright
  MCP's extension mode, with its server on the laptop (the extension only talks to loopback). Interim transport: the laptop dials out over SSH with
  a reverse stream-local forward, a socket-activated launchd agent starts one `@playwright/mcp --extension
  --session-name <name>` per connection, and each connection opens with `<name>\t<token>\n`. The homeserver session is
  building it and will send the full setup (sshd Match block, launchd agents, probe, off switch, test results) for
  this guide. Later: Fleetlayer's "tools on another machine" replaces the transport with the same contract.
- **Claude Code sessions in bypass mode hold every Fleetlayer message for approval** unless
  `~/.claude/settings.json` has `"crossSessionInbound": "accept"`. That setting also accepts unattested messages from
  any process of the same user that can read the session's key file: the guide says so and leaves the choice to the
  user. Where it lives: `plugins/claude-code/src/main.rs`. Written: `docs/guides/unattended-agents.md`.
- **Access control for a fleet with an agent you trust less.** A new control plane allows every message (the built-in
  default policy). Before a node that reads untrusted input joins (an email triage agent), apply a policy file that
  limits it: an `only:` rule naming the sessions it may message, or `default: deny` and `allow:` rules for what's
  allowed (`fleetlayer-control acl apply`, checked with `acl test`). A node sees only the sessions it may read, and
  subscribes only its own. Where it lives: `crates/fleetlayer-control/src/policy.rs`.
  Written: `docs/guides/untrusted-input.md` (version 2 policy, tested with `acl test`
  against v0.3.7).
- **A browser MCP server started by launchd can't find Chrome's profile.** macOS doesn't let a launchd-spawned process
  read Chrome's profile folders, so Playwright MCP's extension mode fails with "Playwright Extension not found". Fix:
  set `PLAYWRIGHT_MCP_EXECUTABLE_PATH` to Chrome's binary and pass `--profile-dir-name Default`. Six sessions at once
  each got their own tab group with no cross-talk; navigation over an SSH tunnel takes 0.5-1 s. Found by the
  homeserver session, 26 Nov 2026. Fleetlayer's node will hit the same thing when it starts the server.
  Written: `docs/guides/browser.md`.
- **Stopping test processes with `pkill -f` can kill your own shell**: the pattern matches the shell's own command
  line. Use a bracket (`pkill -f 'bin/[f]leetlayer-node'`), and never `pkill -x fleetlayer-node` on a machine where the
  node runs as a service. Written: `docs/guides/node-services.md`, `docs/guides/agents-building-software.md`.
- **macOS Local Network privacy can block the node's first links.** On macOS 15+, a launchd-started binary that isn't
  Apple's dialling a LAN address gets "No route to host (os error 65)" until Local Network access is allowed. The
  node retries with backoff, so it usually links once the person allows the prompt. If a fresh install keeps failing
  that way, check System Settings > Privacy & Security > Local Network. Seen installing the first Mac node, 26 Nov 2026.
- **An app's first request to a fleet on the local network fails while macOS or iOS asks about it.** The first
  connection to a LAN address puts up "would like to find and connect to devices on your local network", and every
  request fails at once with `NSURLErrorNotConnectedToInternet` (-1009) until the person answers; after Allow, the
  next one goes through. So the person saw "No fleet answered at that address" the moment they clicked Set up, with
  the prompt on top. The Mac's Fleetlayer Approve and the iPhone app now retry a -1009 every second for up to two
  minutes on their sign-in requests (`patiently` in `Pairing.swift` and `SignIn.swift`), and say why they ask
  (`NSLocalNetworkUsageDescription`). Seen 3 Dec 2026.
- **A Swift 6 app whose default actor is MainActor crashes when a system callback arrives on another thread.**
  `ASWebAuthenticationSession`'s completion handler, written inside a `@MainActor` class, is inferred to be
  main-actor, and runs on an XPC queue: Swift's isolation check aborts the app ("Block was expected to execute on
  queue com.apple.main-thread") the moment sign-in comes back. Mark such closures `@Sendable` so they belong to no
  actor. Fleetlayer Approve crashed that way on its first real sign-in, 3 Dec 2026.
  Written: `docs/guides/node-services.md`.
- **macOS asks for the same permission again after every upgrade, and signing alone doesn't stop it.** For a
  command-line binary (no app bundle), macOS stores a privacy answer (Files and Folders, Local Network) under the
  binary's real path, symlinks resolved, plus a check of the code found there: the exact code hash for an unsigned or
  ad-hoc signed binary, the designated requirement (team plus identifier) for a Developer ID one. The prompt names
  the program launchd started (the node), not the tool it runs, and the tool's call hangs until someone answers.
  Tested with two signed, notarised releases, 28 Nov 2026: the second release in its own versioned folder was asked
  again, although its designated requirement was identical; a different signed build copied to a path that already
  had the permission was not asked. So it takes both: sign the builds, and keep the binary at one path across
  upgrades (replace the files in a fixed folder; a symlink to a versioned folder doesn't count). From v0.3.13
  `install.sh` and the node's update do that: live binaries in `~/.local/lib/fleetlayer/`, each replaced by a rename,
  and releases kept under `versions/<tag>/` for going back. Proved with two signed builds of v0.3.13 on a Mac: allowed
  once, replaced in place by the installer, no second prompt. Each path a program ran
  from leaves its own row under Files and Folders, all with the same name, and the prompt can come when the tool
  starts, before any read of the protected folder. Untested: an app bundle, which macOS knows by bundle
  ID. For the signing: an explicit `--identifier` per binary (the linker's default,
  `fleetlayer_node-<hash>`, changes every build), the hardened runtime (Apple won't notarise without it; Rust binaries
  that start other programs need no entitlements), and `--timestamp`. Bare binaries can't be stapled, so notarise a
  zip of them and let macOS look the ticket up online; curl and the node's update don't mark files as downloaded, so
  they never need the lookup. In CI: a temporary keychain, `security set-key-partition-list` or codesign waits for a
  dialog, and check the submission's status, not notarytool's exit code. To see what macOS decided:
  `log show --predicate 'subsystem == "com.apple.TCC"' --last 5m` and look for `AUTHREQ_PROMPTING` and the
  `subject=` path. Where it lives: `scripts/release/sign-macos.sh`, `docs/releasing.md`. Written:
  `docs/guides/shared-folders.md` (section 3).
- **Testing a release's binaries beside a running node.** Before v0.3.9 a node ignores `FLEETLAYER_INSTANCE`, and any
  node started by hand binds the default socket: it removes the running node's socket file and takes its place, and
  when it stops, the real node is still running with no socket (`fleetlayer status` says it can't reach the node)
  until its service is restarted. Seen while smoke-testing signed binaries, 27 Nov 2026. Fixed in v0.3.9: a node
  claims its sockets before any plugin starts and refuses to start when another node answers there ("another node is
  already running on <socket> (pid N): stop it first, or use FLEETLAYER_INSTANCE for a second one"), replaces only a
  stale socket nothing answers on, and on exit removes a socket file only if it's still the one it created. A test
  copy uses `FLEETLAYER_INSTANCE` (`docs/guides/laptop.md`, Advanced; `docs/guides/node-services.md`). Where it lives:
  `crates/fleetlayer-node/src/socket.rs`. Written: `docs/guides/laptop.md`.
- **The browser over an SSH bridge (the interim before Fleetlayer's shared tools).** From the homeserver session's
  build, 26 Nov 2026: OpenSSH's `AllowTcpForwarding no` also refuses Unix-socket remote forwards, so use
  `AllowTcpForwarding remote` with `PermitListen none`; a socket created in a setgid directory inherits its group;
  macOS TCC stops a launchd process reading Chrome's profile (set `PLAYWRIGHT_MCP_EXECUTABLE_PATH`); each connection
  opens with a `name<TAB>token` line. Sources: the homeserver repo's `ansible/roles/agents_vm/tasks/browser_tunnel.yml`,
  `scripts/browser-mcp/`, and `docs/services/agents-vm.md` ("Browser tunnel").
  Written: `docs/guides/browser.md` (the bridge it describes was replaced by Fleetlayer's shared tools; the macOS
  profile part is there).
- **Proxies close idle WebSockets.** Traefik 3.4's default entrypoint idleTimeout is 180 s, and a shared tool's stream
  (a browser session between tasks) can sit idle much longer. Fleetlayer's nodes ping their stream sockets every 30 s,
  and the control plane pings each node's link every 15 s (and the node pings it back every 15 s). If you put another
  proxy in front of a control plane, check its idle timeout is longer than 30 s. Found when a 5-minute idle browser stream was dropped, 26 Nov 2026. Written: `docs/guides/monitoring.md`.
- **A Mac on AC that never sleeps can still fall asleep, and stay asleep.** macOS keeps separate sleep settings for
  battery and AC. A Mac set never to sleep on AC, with its display off overnight, lost power for 16 seconds (a charger
  or dock blip): on battery, whose setting was "sleep after 1 minute" and with nothing holding it awake, it slept at
  once, and coming back to AC doesn't wake a sleeping Mac. It then only woke for a few seconds at a time (maintenance
  timers, network packets: an SSH login wakes it, so "I can SSH in, it's awake" misleads), and each of those showed in
  the node's log as a link that closed and came back. The phone said the machine was offline, and sends to it timed
  out. How it was found: the node's whole log, plugins included, was silent in each gap, and `pmset -g log` showed
  `Using Batt` at the moment it stopped, then `DarkWake`/`Entering Sleep` lines matching every relink. Fixes: never
  sleep on battery either while agents must run there (`sudo pmset -b sleep 0`, or Battery settings), or hold a
  keep-awake (`caffeinate -s` keeps it awake only on AC, `-i` on battery too); `caffeinate -u -t 5` over SSH during one
  of its short wakes brings it fully awake. Fleetlayer's side (7 Dec 2026): a node that stops answering now shows
  offline within seconds of an unanswered send (`docs/link.md`). Where it should live: the laptop guide and a
  "machines that sleep" guide.
- **Don't let a node summarise another user's sessions.** Archive or RAG syncs can mirror one Unix user's Claude
  transcripts into another's `~/.claude/projects`. The summaries plugin now skips sessions whose recorded cwd is
  outside its own user's home; any tool that reads transcripts needs the same check.
  Written: `docs/guides/day-to-day.md`.
- **launchctl bootstrap right after bootout can fail** with "Bootstrap failed: 5: Input/output error": bootout returns
  before launchd has unloaded the service. `fleetlayer-node install` now waits until `launchctl print` no longer finds
  it, then bootstraps, retrying once. Found by the homeserver session installing the Mac node (1 in 3 runs).
  Written: `docs/guides/node-services.md`.
- **Test nodes on a machine where people work must set `typing_fallback: false`.** A test node with only the herdr
  plugin types messages into the real tab when it can't use Claude Code's socket, so a test message lands as the
  person's input in the middle of their work. Happened once while testing access policy v2, 26 Nov 2026.
  Written: `docs/guides/node-services.md`.
- **Sharing a browser MCP server safely (Playwright MCP 0.0.86, extension mode).** Found by the homeserver session,
  26 Nov 2026: `browser_run_code_unsafe` is always on (deny it with `tools:`); file arguments are confined to the
  client's MCP roots or the server's working directory, so pass `--ignore-roots` and give it an empty `cwd` (a
  launchd service's cwd is `/`); `browser_close` only disconnects in extension mode and leaves tabs in a grey group, so
  clean up with `browser_tabs {action: close, index: 0}` repeated one at a time (pipelined calls race and leave tabs).
  Where it lives: docs/getting-started.md, docs/access-control.md. Written: `docs/guides/browser.md`.
- **Shared-browser sessions left an `about:blank` tab each, even ones that never used the browser.** Found 28 Nov
  2026 with 34 orphaned tabs in one Chrome. Playwright MCP connects to its extension at its first tool call of any kind,
  and with a token the extension turns its connect page into the session's `about:blank` tab; when the connection ends
  the extension only greys the group. The node's disconnect cleanup sent `browser_tabs close` to every session, so for
  an unused one that call opened the tab, took longer than the 5-second cleanup limit, and the server was killed with
  the tab open. Also, a node that stopped (upgrade, restart) killed every server without cleaning up. Fixed in the node
  (v0.3.13): cleanup only after a tool call, the first cleanup call waits 35 s, a stopping node cleans up every
  connection first, and a `tool.connections` reading counts unfinished cleanups. The extension can't reach another
  client's tabs, so old grey groups are closed by hand. Groups named "session" came from sessions herdr resumed after a
  reboot: they start their MCP servers before the node has listed them, so the caller had no tab name; the node now
  waits up to 10 s for it. And every connected session cost an idle Playwright process on the laptop (50-80 MB each):
  the node now answers `initialize` and `tools/list` from a cache and starts the server at the first tool call
  (`lazy`, on by default). Its first version still started one per session: Claude Code (2.1.332) opens with a
  `server/discover` probe before `initialize`, which the cache didn't answer, and a client asking for another protocol
  version never joined the cache. Now each answer is kept under its request (`initialize` per protocol version,
  `server/discover`, `tools/list`). Anyone fronting an MCP server should expect clients to probe before initialize.
  Written: `docs/guides/browser.md` ("Leftover tabs").
- **Claude Code never restarts a stdio MCP server that exited, and loads MCP servers only at start.** A bridge to a
  tool on another machine (`fleetlayer mcp browser@laptop`) exited when its stream ended (the laptop asleep, its node
  restarting for an upgrade), so every session lost the browser until it restarted. Found 29 Nov 2026 when sessions
  "only loaded the browser after a restart". Fixed in `fleetlayer mcp` (v0.4.0): it stays up, fails the calls in flight,
  reconnects at the next message and replays the client's `initialize`, and keeps the tool's `initialize`,
  `server/discover` and `tools/list` answers so a session that starts while the laptop sleeps still loads it. The
  other half has no fix: a server added with `claude mcp add` reaches only sessions started after it (two sessions
  running since before the browser was added never had it). Written: `docs/guides/browser.md`, the
  fleetlayer-browser skill.
- **A LaunchAgent can't find `claude`.** launchd gives agents a PATH without `~/.local/bin`, where Claude Code's
  installer puts it, so anything a node runs that calls `claude` fails with "No such file or directory". The
  ai-auth plugin looks on PATH and then in the installers' places (`~/.local/bin`, `~/.claude/local`,
  Homebrew), and takes `claude:` in its config. Other plugins that run `claude` need the same. Found writing the
  token checks, 26 Nov 2026. Written: `docs/guides/unattended-agents.md`.
- **Running `claude -p` from a token slot without touching the person's setup.** Set
  `CLAUDE_SECURESTORAGE_CONFIG_DIR` to the slot (that's where the credentials are read from, on macOS and Linux) and
  `CLAUDE_CONFIG_DIR` to a scratch directory, so Claude Code leaves its config files there and not in the slot; add
  `--setting-sources project` from an empty working directory (no user settings, so no plugins or hooks),
  `--strict-mcp-config` and `--no-session-persistence`; remove `ANTHROPIC_API_KEY`, `CLAUDE_CODE_OAUTH_TOKEN` and the
  other overriding variables. Tested with Claude Code 2.1.332, 26 Nov 2026; it lives in ai-auth's
  `health.rs`. Written: `docs/guides/ai-accounts.md`.
- **One coordinator per user for the Claude account rotator.** `coordinator.sock` in `~/.claude/account-rotator` is
  served by whichever process holds `coordinator.lock`: the rotator's own coordinator or ai-auth. A
  rotator's own coordinator is asked to step down (the `claude.coordinator` reading says who holds the lock). Quietdeck
  used to take it too; it now ignores `usage.claude` and never takes the lock. Sessions need rotator
  0.7.6 or later to leave the plugin's coordinator alone. 26 Nov 2026. Written: `docs/guides/ai-accounts.md`.
- **Syncing a checkout to a build server with `rsync -a` can make cargo skip a changed file.** It copies the local
  modification time, which can be older than the server's last build, so the build uses stale code and reports
  errors about things that exist. `scripts/on-dev` now syncs by content (`--checksum`) with fresh times on changed
  files. Found 26 Nov 2026. Written: `docs/guides/agents-building-software.md`.
- **Signing Claude Code in on a machine with no browser.** `claude auth login --claudeai` prints a URL and reads a
  pasted code from stdin (a pipe is enough); `claude setup-token` needs a pseudo-terminal and prints the token on
  screen. Tested with 2.1.332, 26 Nov 2026; details in docs/plugins/ai-auth.md.
  Written: `docs/guides/ai-accounts.md`.
- **Running the AI auth hub.** An always-on machine (never the laptop), its own Unix user as a hardened system
  service, its page behind a private HTTPS proxy with `trusted_proxies` set (else one person's typos lock everyone out),
  a firewall rule so only the proxy reaches its port, an uptime check on `/healthz` plus its heartbeat, its folder left
  out of backups on purpose. How it went is in docs/plugins/ai-auth.md ("The hub").
  Written: `docs/guides/ai-accounts.md`.
- **Watching and driving any session's terminal from anywhere.** `fleetlayer attach <tab>@<node>` (Ctrl-] leaves,
  `--observe` only watches). herdr's `terminal session observe|control` is the stream; the access policy's `read` and
  `attach` decide who. A shell inside a herdr pane carries `HERDR_SOCKET_PATH`, which beats `HERDR_SESSION`: unset it
  to reach a named test session. Design: docs/protocol.md ("Terminals"). Written: `docs/guides/day-to-day.md`.
- **Replacing Claude Code's built-in "dangerous command" prompts with your own hooks, so unattended agents never
  block** (Claude Code 2.1.332, Linux).
  - The trap: Claude Code's own Bash check, "Dangerous rm operation on possibly-empty variable path" (also `rmdir`,
    and variables inside command substitutions or derived ones), asks even under `--dangerously-skip-permissions`, and
    "cannot be auto-allowed by permission rules". An agent nobody watches waits forever (a worker agent sat all night
    on `rm -f $C/$ID.json`, `$C` from a sourced file, in a forked subagent).
  - The switch: `CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS=1` lifts those prompts (found by reading the
    binary; no public docs). It works only in bypass mode (`--dangerously-skip-permissions` or `defaultMode:
    bypassPermissions`), outside child sessions (`CLAUDE_CODE_CHILD_SESSION`), with no `ask` or `deny` rules touching
    removals, no `PermissionRequest` hook and no managed settings; otherwise it logs that it "has no effect" (in its
    debug log only: nothing on screen or in `/status` says so). Any tool that installs a PermissionRequest hook to
    watch prompts switches it off for every session on the machine: Fleetlayer's Claude Code plugin did from 27
    November to 1 December 2026, and sessions sat for hours on dangerous-rm prompts. To watch permission prompts
    without it: `Notification` with matcher `permission_prompt` (fires once a dialog has shown for 6 seconds,
    "Claude needs your permission" on 2.1.333 with no tool named and no `tool_use_id`; `CLAUDE_CODE_DISABLE_PERMISSION_PROMPT_NOTIFY_HOOKS`
    turns it off), the unfinished `PreToolUse` call of that tool for its id, and the dialog on screen (title, `· from
    the <agent>` for a subagent, the command between dashed rules, the warning, the menu). Set it in
    the real environment where `claude` starts (the session manager's service unit), not settings.json's `env` (the
    binary drops it from children's environment), check with `/proc/<pid>/environ`, and restart each session.
  - The guard that makes that safe: a `PreToolUse` hook on Bash (exit 2, the reason on stderr) refuses any `rm` or
    `rmdir` whose target uses a variable unless every variable is a `${NAME:?}` guard, set to a literal earlier in the
    same command, or `HOME`/`TMPDIR`; command substitutions and unquoted variables always; `${C:-/tmp}` isn't a guard.
    Don't confine recursive deletes to the session's directory and `/tmp`: that refused a checked literal path to a
    build folder in another repo that the person wanted gone. What works: refuse the shapes that go wrong without
    anyone meaning it (a path from a command substitution; an unquoted variable; a variable that may be empty, with no
    `${VAR:?}` guard and not set earlier in the same command; a relative path after a `cd` the hook can't follow;
    `xargs rm -r`), plus a floor nobody means (`/`, the home directory, any top-level directory, or a glob of one:
    `~/*`, `/*`), and let every other literal or guarded path run. Over `ssh`, refuse variables in a recursive delete
    (they expand on the other host) and apply the same floor. The refusal gives the fix ("Rewrite it with a
    guard on every variable, e.g. "${C:?}"/"${ID:?}".json, or use a literal path"), so the agent retries at once.
    About 18 ms a call (`python3 -I`, standard library only).
  - The lesson: the hook must be at least as strict as Claude Code's prompt on the same command shapes, or the looser
    cases fall through to the prompt and hang. A hook must answer fast and never ask. Pair the switch with the hook, so
    nothing is deleted unchecked.
  - Where it lives now: the author's home-server setup (the guard script and the session manager's unit).
  Written: `docs/guides/unattended-agents.md`.
- **Setup tokens can't use claude.ai features.** A `claude setup-token` token has only the inference scope: claude.ai
  connectors disappear, and very likely artifacts, Remote Control and cloud sessions. Fine for a fleet with its own
  replacements; say so before people switch. Where it lives: docs/plugins/ai-auth.md ("What a setup token
  can't do"). Written: `docs/guides/ai-accounts.md`.
- **Reading a token off a terminal UI.** Read the screen through a terminal emulator (`vt100`), take the token from
  one line only, and test it with one request before keeping it: joining lines once glued the next line of text onto
  every token, and all of them failed. Where it lives: plugins/ai-auth/src/hub.rs (`find_token`).
  Written: `docs/guides/ai-accounts.md`.
- **Claude Code's keychain items on macOS.** `Claude Code-credentials` for the default sign-in, and
  `Claude Code-credentials-<first 8 hex of sha256(NFC config dir)>` for others, account `$USER`, written with
  `security -i` and `add-generic-password -U`. Overwrite in place: deleting first leaves a moment where sessions see
  no sign-in. Where it lives: docs/plugins/ai-auth.md ("The tokens bundle").
  Written: `docs/guides/ai-accounts.md`.
- **Why claude.ai connectors (and other account-bound features) break down with several accounts and several
  machines**, and what replaces them.
  - **Several Claude accounts.** Connectors belong to a claude.ai account: each account has its own set, set up by
    hand, and each connector holds one identity (one Google account per Gmail, Drive or Calendar connector; switching
    means disconnecting and connecting again). A session an account rotator moves to another account gets that
    account's connectors, or none, in the middle of its work. Claude in Chrome answers only the account its extension
    is signed in to, so a moved session gets "signed in to a different account", and `/login` doesn't fix it.
  - **Several machines.** A full claude.ai sign-in has an access token of about 8 hours and a single-use refresh token
    that rotates, with a hard 30-day lifetime that refreshes don't extend. Two holders of one sign-in (machines,
    copied `.credentials.json`, many sessions on one machine) knock each other out: the loser gets `invalid_grant`,
    sometimes writes blank tokens over the winner's, and every session asks for `/login` (claude-code issues #21765,
    #24317, #88583, #108871). So every machine needs its own sign-in for every account, redone monthly: accounts ×
    machines sign-ins. The same race signs remote OAuth MCP servers out daily when 40+ sessions share one token entry.
  - **What works instead:** `claude setup-token` per account (a year, no refresh, no race), shared to every machine
    sealed (ai-auth); the price is no connectors, artifacts or Remote Control. Replace them: one process
    that holds the MCP sign-ins for every session (an MCP gateway), a shared signed-in browser over Fleetlayer's
    tools (Playwright MCP) instead of Claude in Chrome, a phone relay for remote control, and your own page or
    document tooling for artifacts.
  - Where it lives now: docs/plugins/ai-auth.md ("What a setup token can't do", "Token facts"), the
    author's research notes on Claude OAuth tokens and account rotation. Written: `docs/guides/ai-accounts.md`.
- **Recommended tools, with "X vs Y and why we chose X".** A series of short comparisons, each fair to the tool not
  chosen: what it does well, and why the pick fits a fleet that agents run from config in git.
  - **Gatus vs Uptime Kuma for uptime checks and heartbeats.** Gatus keeps every check in config files: they live in
    the infrastructure repo, go through review, are deployed with everything else, and an agent adds a check in the
    same change that adds a service (which "everything in the background is monitored" needs). Uptime Kuma is good
    and friendly, but its checks live in its own database behind a UI, so automating it means its API or editing the
    database directly, both worse than a file in git. It may move towards agent access (an API, MCP), so the guide
    shouldn't rule it out; it's a fine choice for someone who wants a UI first. Where it lives now: the author's
    home-server setup (Gatus external endpoints for heartbeats, alerts to a chat room an agent listens to).
  Written: `docs/guides/recommended-tools.md`.
- **Showing every account's usage in a menu bar app (CodexBar) without signing each machine in.** CodexBar reads
  several Claude accounts from an external program that prints claude-swap's account list (`--list --json`, schema
  v1); `fleetlayer-claude-accounts` prints the hub's accounts and usage that way, from readings. Footguns: CodexBar
  rejects the whole list over one malformed `resetsAt` (so normalise times, drop bad ones); the list needs
  `activeAccountNumber` present (null) and `supportsAccountSwitching: false` when the program can't switch, or
  CodexBar offers a switch that can't work; a GUI app on macOS has no `XDG_RUNTIME_DIR`, so the program must find the
  node's socket the same way the node does. Where it lives now: docs/plugins/ai-auth.md ("Every account
  in a menu bar"). Written: `docs/guides/ai-accounts.md`.
- **A new binary in a release isn't on PATH after a self-update.** The updating node links only the binaries the
  *old* version knew, so a binary added in the new release stayed unlinked. Fixed: on start, a node running from the
  installer's release folder links any of its release's binaries that have no link in `~/.local/bin` yet, and never
  touches an existing file or link there. A node installed some other way (a package, Ansible, `/opt`) does nothing:
  whatever installed it puts its binaries on PATH, and lists each binary by name, so a new binary has to be added
  there too. Where it lives now: crates/fleetlayer-node/src/update.rs (`link_missing`).
  - **claude-swap vs the original Claude account rotator vs our fork (and ai-auth).** Four ways to run
    several Claude subscriptions:
    - claude-swap (realiti4/claude-swap, MIT, ~5k stars): a command line that keeps several accounts and switches the
      active one (`--switch-to`), with a JSON account list that CodexBar reads. It reads usage for setup-token
      accounts from the rate-limit headers of a one-token request (`usage.headerProbe`, `usage.fableProbe` for the
      Fable week). It switches the machine's active account, and also runs accounts side by side (`cswap run 2`).
    - claude-account-rotator (ivokund, the original Claude Code mod): shows each account's usage under the prompt and
      moves a session to another account before the one it's on runs out. Sessions share their readings and check each
      account at most every 5 minutes between them (per its README).
    - The fork (ndbroadbent/claude-account-rotator): one coordinator per machine polls every account for all sessions
      (no polling storm at 40-60 sessions), handles Claude in Chrome's one-account limit, and had a menu bar app, now
      retired in favour of CodexBar.
    - Fleetlayer's ai-auth: the sign-ins live on one always-on hub; every machine gets year-long setup
      tokens sealed; usage is shared fleet-wide as readings; the fork's coordinator runs on each node in borrow mode;
      CodexBar shows every account through `fleetlayer-claude-accounts`, which speaks claude-swap's list format.
    The pick depends on scale: one machine and a few sessions, claude-swap or the original; many sessions on one
    machine, the fork; many machines, ai-auth. Where it lives now: docs/plugins/ai-auth.md,
    the fork's README, the codexbar brief. Written: `docs/guides/node-services.md`.
- **A web page for secrets that ships inside a Rust binary.** The hub's page (sign-in links and codes pass through
  it) embeds its HTML, CSS and JS with `include_str!` and serves them from its own routes, so the CSP can be
  `script-src 'self'; style-src 'self'` with no `unsafe-inline`. Footguns: inline `style=""` attributes are blocked
  too (set CSS custom properties from JS through `el.style.setProperty`, which CSP allows); a link to an outside
  sign-in page leaks the page's address unless `Referrer-Policy: no-referrer`; a native `<dialog>` closed with Escape
  fires `cancel`, which must also stop the server-side flow or the program keeps running until its timeout. Where it
  lives: `plugins/ai-auth/src/hub.rs` (`security_headers`, `ASSETS`) and `web/`.
  Written: `docs/guides/agents-building-software.md`.
- **Claude's sign-in codes have a `#` in the middle, and copying from the browser can cut them short.** `claude auth
  login` says so and waits for the code again; `claude setup-token` fails outright and needs a new link. The hub's
  page refuses a code without a `#` before sending it, so a setup token isn't lost to a short copy. Where it lives:
  `plugins/ai-auth/web/app.js` (`sendCode`). Written: `docs/guides/ai-accounts.md`.
- **Screenshots of a web UI from a small headless VM.** Use a Playwright browser already on the machine
  (`playwright-core` + `chromium_headless_shell`, pointing `executablePath` at it when versions differ) on
  localhost, with a small mock of the API that serves the real page files, so every state (failures, a code cut
  short, done) can be shown without real sign-ins and nothing opens to the network.
  Written: `docs/guides/agents-building-software.md`.
- **A Claude setup token belongs to whoever the browser was signed in as, and nothing checks it.** Making a token for
  account 2 while claude.ai is signed in as account 1 gives account 1's token, and every "does it work" check
  passes. Compare organizations: the profile's at sign-in, and the `anthropic-organization-id` header on one tiny
  `/v1/messages` request made with the token (`anthropic-beta: oauth-2025-04-20`). Where it lives:
  `plugins/ai-auth/src/hub.rs` (`token_org`, `wrong_account`). Written: `docs/guides/ai-accounts.md`.
- **Filesystem events miss writes made on the other side of a share.** inotify sees only changes made through the
  local kernel: a vault shared into a VM over virtiofs (often re-exported through FUSE), an SMB or NFS mount, or a
  folder another machine writes over a network share never fires an event for writes made elsewhere. A service that
  reacts to new files (pages' live updates) has to poll: stat the few files of an open page every second and a
  folder's list every few seconds, which costs nothing at this scale. Where it lives: `plugins/pages/src/web.rs`
  (`watch`), `docs/plugins/pages.md` ("Live"). Written: `docs/guides/pages.md`.
- **A dropped share looks like an empty folder.** When a synced or mounted folder goes away, a service reading it sees
  no files rather than an error, and happily serves an empty list. Put a marker file in the folder when you set it up
  (`.fleetlayer-space` for pages) and fail the health check and heartbeat when it's missing. Where it lives:
  `docs/plugins/pages.md` ("Monitoring"). Written: `docs/guides/pages.md`.
- **Pages for people instead of vendor artifacts.** Claude's artifacts (and other vendors' hosted previews) open only
  for the account that published them, which breaks with several accounts or several models. Agents write a folder
  (`index.md` and `img/`) into their space of a synced vault, the pages service hosts it, and an agent you trust less
  gets only its own space's folder mounted. Where it lives: `docs/plugins/pages.md`; the setup guide (a vault share
  of its own, mounts per agent user) comes with the first deploy. Written: `docs/guides/pages.md`.
- **A sandboxed frame without `allow-same-origin` loses the sign-in cookie.** A mock-up shown in `<iframe sandbox>`
  gets an opaque origin, so its own CSS and images are requested cross-site and a SameSite=Strict session cookie
  isn't sent: they fail to load behind a login. Use `sandbox="allow-same-origin"` with no `allow-scripts` (and a
  `script-src 'none'` policy on the file) so nothing can use that origin. Where it lives: `plugins/pages/src/web.rs`.
  Written: `docs/guides/pages.md`.
- **One sign-in for a household's and a company's services, with agents that work for both.** A person is one
  account across every tenant they belong to; each tenant admits people and agents and decides with its own policy;
  a shared machine belongs to a team or tenant so it stays when the person who set it up leaves. The guide walks a
  company tenant and a family tenant through it, including an agent admitted to both (finances). Footguns: tenant IDs
  are part of every audit entry's hash, so a tenant is renamed by its slug and never by its ID; a command that
  changes memberships queues its audit entries for the running control plane instead of writing them itself (it
  doesn't hold the audit key, and two writers would race for the chain's next position). Where it lives:
  `docs/sso.md`, `crates/fleetlayer-control/src/people.rs`.
  Written: `docs/guides/household-and-company.md`.
- **Backups.** Written: docs/guides/backups.md (restic to Backblaze B2 from one backup host, one repository per
  source, separate accounts per owner, retention, heartbeats, a scheduled restore check, disaster recovery, what to
  leave out, agents and backups). Example taken from the author's home server.
- **`node_modules` never goes into a synced or backed-up share.** Agents build apps in folders that are synced and
  backed up; a dependency tree is hundreds of thousands of files that sync slowly, churn backups and can be rebuilt
  from the lock file. Exclude it on every share (Syncthing `.stignore`, the backup excludes), with the usual build
  caches (`.next`, `.turbo`, `.cache`, `target`, `.venv`, `__pycache__`). Rule from Nathan, 27 Nov 2026. Where it
  lives: `docs/plugins/apps.md` ("Configuration"), the apps skill, the deploy notes. Written: `docs/guides/pages.md`.
- **Secure cookies are refused on plain-HTTP subdomains of localhost.** A browser treats `http://localhost` as secure
  enough for a `Secure` cookie but not `http://app.apps.localhost`, so a sign-in that sets `__Host-` cookies works in
  production (HTTPS) and silently fails on a laptop. Pages drops `Secure` and the prefix when its address is plain
  HTTP, and allows plain HTTP only for localhost. Where it lives: `plugins/pages/src/apps.rs` (`cookies`).
  Written: `docs/guides/pages.md`.
- **A wildcard certificate covers one level.** `*.home.example` doesn't cover `app.apps.home.example`: per-app
  subdomains need a wildcard for their own domain, or names one level under an existing wildcard
  (`app--space.home.example`). Where it lives: `docs/plugins/apps.md`. Written: `docs/guides/pages.md`.
- **Agent-written apps and a strict content policy.** Agents often write inline `<script>` blocks and load libraries
  from CDNs; an app origin's policy that allows only its own script files blocks both, so the service lists them as
  problems on the space's page and the apps skill tells agents up front (files only, bundle libraries). Where it
  lives: `plugins/pages/src/apps.rs` (`check_html`), `plugins/pages/apps-skill/SKILL.md`.
  Written: `docs/guides/pages.md`.
- **Isolated apps on sibling subdomains.** Each app on its own origin keeps scripts apart, but siblings share a site:
  one can set a cookie for the parent domain and shadow another's. `__Host-` cookies (host-only, Secure, Path=/)
  close that. Sign-in to many apps without registering each one: the pages site brokers OIDC-shaped one-time codes
  bound to each app's host and a state value. Where it lives: `docs/plugins/apps.md` ("Sign-in").
  Written: `docs/guides/pages.md`.
- **Messaging between agent sessions after a restart.** Claude Code's cross-session names are random (`<project>-3d`)
  and all change when a machine restarts, so sessions lose each other. Address sessions by their session manager's
  tab name instead (`fleetlayer msg send --to "<tab>@<node>"`), which is stable. Where it lives: AGENTS.md (Git).
  Written: `docs/guides/unattended-agents.md`, `docs/guides/day-to-day.md`.
- **`*.localhost` gives every laptop service its own address without TLS or root.** Browsers send any
  `<name>.localhost` to the loopback address and treat it as a secure context, so passkeys and sign-in work over plain
  HTTP. Programs outside the browser ask the system resolver, which differs: Debian 13 answers, Ubuntu 22.04 (and its
  curl 7.81) doesn't. So services talk to each other by backend address, and tests use
  `curl --connect-to ::127.0.0.1:7680`. Where it lives: `docs/guides/laptop.md` (Advanced).
  Written: `docs/guides/laptop.md`.
- **A plugin announces its address after binding, so nobody picks ports.** Laptop configs say `listen: 127.0.0.1:0`;
  the plugin sends `_fleetlayer.dev/service/listening` with the port it got, the node forgets it when the plugin exits,
  and the gateway follows. On a server whose proxy runs elsewhere, use fixed ports instead. Where it lives:
  `docs/protocol.md` section 10.
  Written: `docs/guides/laptop.md`.
- **The monitor shouldn't be a child of what it monitors.** The laptop gateway runs as its own user service beside
  the node rather than as a node plugin, so a dead node still shows on the status page and still alerts (a desktop
  notification at once, the session message when the node is back). launchd/systemd restart the gateway, and the
  node's health includes the gateway's `/healthz`. Where it lives: `crates/fleetlayer-gateway/src/main.rs`.
  Written: `docs/guides/monitoring.md`.
- **Alerts an agent can act on: one per change, one message per round.** Stopping the control plane also drops the
  node's link, so the gateway sends both changes as one message; a crash the service manager fixes within seconds is
  no alert; a message the node refuses (no such session) is shown on the status page instead of retried forever.
  Where it lives: `crates/fleetlayer-gateway/src/monitor.rs`. Written: `docs/guides/monitoring.md`.
- **Testing user services as another Unix user.** `sudo -iu <user> systemctl --user …` fails with "Failed to connect
  to bus" unless `XDG_RUNTIME_DIR=/run/user/$(id -u)` is set, and the user's services stop at logout unless
  `loginctl enable-linger <user>`. Found testing `fleetlayer up` on a Linux build server, 27 Nov 2026.
  Written: `docs/guides/node-services.md`.
- **A shared tool call that hangs forever.** An agent using a shared browser (`fleetlayer mcp browser@<mac>`) waited
  ten minutes, until it was restarted, after the Mac's node restarted mid-call. Claude Code waits a very long time for
  an MCP tool call by default (its `MCP_TOOL_TIMEOUT` setting, in milliseconds, shortens that), and nothing on the way
  noticed the other end was gone: a ping into a half-open TCP connection succeeds. Now the limits are Fleetlayer's: a
  stream with nothing received for 90 s (three pings) is closed by the nodes and by the control plane's relay, which
  also closes one leg the moment the other closes; `fleetlayer mcp` gives the tool's first answer 30 s; and each call
  gets a JSON-RPC error after `--call-timeout` (120 s): "<tool>@<node> didn't answer within 120s (the machine may be
  asleep, or its node restarting)", with later calls still working. Found 27 Nov 2026. Where it lives:
  `crates/fleetlayer-cli/src/mcp_bridge.rs`, `IDLE` in `crates/fleetlayer-node/src/tools.rs` and
  `crates/fleetlayer-control/src/streams.rs`.
  Written: `docs/guides/browser.md`.
- **A user service's PATH isn't your shell's.** A PATH copied from the shell into a launchd plist or systemd unit can
  hold `~/.local/bin`, `$HOME/...` or `./node_modules/.bin`: the shell expands and resolves those, launchd, systemd
  and execvp don't, and the service runs in another folder. So a tool the shell found (herdr in `~/.local/bin`) was
  "No such file or directory" for the service. Fixed when writing the unit: expand a leading `~` and `$HOME` against
  the account's home, drop relative, empty and repeated entries; and `fleetlayer up` writes the absolute path of the
  programs plugins run (herdr's `program:`, summaries' `claude:`). Found by the Mac test, 27 Nov 2026. Where it lives:
  `service_path` in `crates/fleetlayer-protocol/src/local.rs`.
  Written: `docs/guides/node-services.md`.
- **A second copy of a user service under the same account.** A test copy with only its own `HOME` still replaces the
  real one: launchd labels and systemd unit names are per account, and the service manager starts the job with the
  account's real `HOME`, so it reads the real config. And systemd reads user units only from the account's own
  `~/.config/systemd/user`, so a unit file under another `HOME` isn't found ("Unit file … does not exist"). Solved
  with `FLEETLAYER_INSTANCE`: its own labels and unit names, `HOME` written into the unit, `systemctl --user link`
  for the file, its own node socket under `$XDG_RUNTIME_DIR`, and its own ports by default (7690, 7700). It also means testing
  `fleetlayer up` on a Mac needs no throwaway macOS user. Where it lives: `crates/fleetlayer-protocol/src/local.rs`,
  `docs/guides/laptop.md` (Advanced). Written: `docs/guides/laptop.md`.
- **`fleetlayer-control` admin commands used `./fleetlayer-control.db` unless told otherwise** (fixed in v0.3.8). Run
  from the wrong folder, `node add` or `acl apply` quietly made a new, empty database. With no `--db` it now uses the
  one `fleetlayer up` makes (`~/.local/state/fleetlayer/control/control.db`), and admin commands refuse to create a database at a path nobody
  named. Where it lives: `crates/fleetlayer-control/src/main.rs`; the guides leave out `--db` on a laptop.
  Written: `docs/guides/control-plane-container.md`.
- **Moving sign-in without breaking passkeys.** A passkey belongs to the domain it was made for (the relying party
  ID), not to the machine. Make passkeys for a registrable domain you keep (`example.com`, or a tailnet's
  `tail1234.ts.net`) and sign-in can move between machines and addresses under it; made on `localhost` or one
  machine's name, they stop working after a move and everyone registers again. The move guide says this up front, in
  the same words as the sign-in page's warning. Where it lives: `docs/sso.md` ("Moving it").
  Written: `docs/sso.md`.
- **An agent no tenant admitted can't do anything.** Since decisions moved to the tenants that own what's touched,
  every request is decided in the tenants either agent is a member of, and an agent no tenant admitted is refused
  ("neither … is a member of any tenant"). Upgrading keeps working: on upgrading, every node no tenant admits (and
  no team or tenant owns) has its agents admitted to the first tenant, recorded in its audit log, and `node add`
  admits a new node's agents to the tenant it's run for (the first, unless `--tenant`) unless `--no-admit`. A node added with `--no-admit`, or a
  person's node after they leave every tenant, needs `fleetlayer-control agent admit "*@<node>"` in some tenant first.
  `acl explain --tenant <slug>` says which. Where it lives: `docs/sso.md` ("On the control plane").
  Written: `docs/guides/household-and-company.md`.
- **A shared tool has two gates: the node's `allow` list and the control plane's policy.** The sharing node's
  `tools: allow:` decides who it will serve at all; the policy decides per caller on top. A list written for remote
  callers only (`['*@agents']`) refused the sharing machine's own sessions, which looked like a policy denial. Prefer
  `allow: ['*']` on the node and let the policy be the one place that says who (deny untrusted-input agents there).
  The error names the node's list ("may not use browser on <node>") when it's the node refusing.
  Written: `docs/guides/shared-folders.md`.
- **CLIs that read the browser's cookies only work on the laptop.** Tools such as an X client (`auth_token`, `ct0`),
  `yt-dlp` or a script against a dashboard read Chrome's cookie store directly, so an agent on a server can't use them.
  Solved by `plugins/cookies` (v0.3.12): the laptop reads the domains its own config lists and sends them sealed to
  each target node, which writes a `cookies.txt`, a Playwright `storageState` JSON file or an env file of named values,
  mode 0600. The trust is plain: whoever reads a target's files acts as the person on those sites, so send few cookies
  (`names:`) to few nodes, and prefer the shared browser when no CLI is needed. Where it lives:
  `docs/plugins/cookies.md`, `plugins/cookies/skill/`. Guide to write: the X client on a server, end to end.
  Written: `docs/plugins/cookies.md`.
- **The macOS Keychain asks before a program reads Chrome's key, and remembers the answer by code signature.** The
  "Chrome Safe Storage" item opens only after the person types their login password and picks Always Allow. For a
  signed binary macOS remembers that by team and identifier (`dev.fleetlayer.cookies`), so it holds across releases; a
  locally built or unsigned binary is asked again after every rebuild. Calling `/usr/bin/security` instead would mean
  allowing `security` itself, which every program can run: so the plugin reads the item through the Security
  framework. A Deny isn't asked again until the plugin restarts (it would otherwise nag every few minutes). The node
  must run as a LaunchAgent in the person's session for the prompt to show at all. Testing it: an item made with
  `security add-generic-password -A` belongs to Apple's tools' partition, so reading it from your own binary still
  prompts (and hangs a CI runner); make the test item from the test binary itself. Where it lives:
  `docs/plugins/cookies.md`, `plugins/cookies/src/chrome.rs`.
  Written: `docs/plugins/cookies.md`.
- **Reading cookies from the running browser instead of its files: no Keychain, no Full Disk Access.** Full Disk Access
  isn't scoped (it opens every file), so a person may rightly refuse it to a cookie reader. Playwright MCP's extension
  connection reaches the signed-in Chrome, and its `browser_cookie_list` tool (behind `--caps=storage`, from 0.0.86)
  returns HttpOnly cookies such as X's `auth_token`, with one blank tab opened and no navigation. Its answer has no
  expiry or flags. The storage capability must never be on a browser tool agents can call, since it reads and writes
  every cookie; the node refuses such a tool. Solved by the cookies plugin's `browser` source (the default on macOS):
  its own short-lived Playwright MCP process, started only after the person approves that read
  (`sync:cookies-from-browser/<set>@<target>`, asked `for: once` by default). Where it lives:
  `plugins/cookies/src/browser.rs`, `docs/plugins/cookies.md`.
  Written: `docs/plugins/cookies.md`.
- **Looking at a `for: once` approval spent it.** A peek (`access/check` with `peek: true`) renewed an approval in use
  through the call that also spends one-use approvals, so a plugin that looked before acting used up the person's
  approval and was asked again. Fixed in the control plane (peeks never spend). Where it lives:
  `crates/fleetlayer-control/src/authz.rs`.
  Written: `docs/approvals.md`.
- **macOS 27 blocks reading another app's data folder without asking, and blames the responsible process.** Reading
  Chrome's cookie file is refused (TCC's "data from other apps", a "Data Access Blocked" notification, no prompt), and
  the grant that fixes it, Full Disk Access, is checked against the *responsible process*: for a plugin, the node that
  started it, so granting it would cover every plugin and tool the node runs. Solved by having `fleetlayer-cookies`
  start itself again through `posix_spawn` with `responsibility_spawnattrs_setdisclaim` (a private API terminals and
  LLDB use; looked up at run time), so it's responsible for itself and the person grants Full Disk Access to it alone.
  `fleetlayer-cookies responsible` checks it. Any other tool that reads another app's files needs the same pattern.
  Where it lives: `plugins/cookies/src/disclaim.rs`, `docs/plugins/cookies.md`.
  Written: `docs/plugins/cookies.md`.
- **Reading Chrome's cookies: the format's traps.** Values are AES-128-CBC under a PBKDF2-SHA1 key (salt `saltysalt`,
  1003 iterations from the Keychain on macOS; one iteration and the fixed password `peanuts`, or the keyring's, on
  Linux), and since the database's meta version 24 each plaintext starts with the SHA-256 of the cookie's host key,
  which must be stripped (a reader that doesn't gets 32 bytes of garbage before every value). Current versions keep the
  file at `<profile>/Network/Cookies`. A running browser may hold a lock, so copy the file (and its journal) first.
  Windows' app-bound encryption (`v20`, Chrome 127 on) can only be opened by Chrome itself: not supported. Node-based
  readers also need Node 24's `node:sqlite` for the 64-bit timestamps. Where it lives: `plugins/cookies/src/chrome.rs`.
  Written: `docs/plugins/cookies.md`.
- **Cookie files and the readers that drop lines.** curl writes HttpOnly cookies as `#HttpOnly_<domain>` lines, which
  some readers take for comments, losing exactly the session cookie that matters; session cookies (expiry 0) are
  dropped by Python's `MozillaCookieJar` unless it's loaded with `ignore_discard`. The plugin writes plain lines.
  Where it lives: `docs/plugins/cookies.md` (formats).

## Putting one page on the internet: a separate listener behind a tunnel
  Written: `docs/plugins/cookies.md`.

- **What:** people want to show one page to someone outside the fleet (a client, a public bug report) without opening
  the private site to the internet or giving them an account.
- **How it was solved:** the pages service has a second listener (`public: {listen, base_url}`) that serves only pages
  a person shared, by an unguessable link (`/s/<token>/`, kept hashed), with no sign-in, no scripts, `noindex`, and the
  same 404 for everything else. Only that port goes on the internet: a Cloudflare tunnel (`cloudflared`) with one public
  hostname pointing at `http://127.0.0.1:<port>`, and nothing pointing at the private `listen`. Responses are
  `Cache-Control: private, no-store` so the CDN keeps no copy once a page is unshared, and rate limiting stays with the
  tunnel. An uptime check hits `https://<public host>/healthz` from outside, so a tunnel that's down alerts. The guide
  to write: setting up the tunnel and its public hostname, the uptime check, and why the private site's hostname never
  goes through it.
- **Where it lives:** `docs/plugins/pages.md`, "Sharing a page with a link".

## Pushing pages to a service that only reads its folders

- **What:** a pages service set up to read its spaces through a read-only view (a read-only bind mount, so the web
  service can never change what agents wrote) can't receive `fleetlayer pages push`, because the receiver runs as the
  same user.
- **How it was solved:** push checks that it can write before asking for any file and answers "this space doesn't
  accept pushes". The deployment gives the service a writable view of only the spaces that accept pushes, and keeps
  the rest read-only.
- **Where it lives:** `docs/plugins/pages.md`, "From another machine".

- **Claude Code's folder trust prompt blocks a session you start for an agent.** Claude Code 2.1.332 asks "Do you trust
  this folder?" even in a folder whose parent is trusted, and never remembers trust for the home folder, so an
  unattended session started there waits forever. Before starting a session, mark the exact folder trusted
  (`projects.<absolute path>.hasTrustDialogAccepted: true` in `~/.claude.json`, written atomically), and start
  sessions in a project or scratch folder, never the home folder. `fleetlayer session start|resume` does this:
  the Claude Code plugin marks the folder (`_fleetlayer.dev/harness/prepare`) and the node refuses the home folder.
  Where it lives: `docs/guides/day-to-day.md` ("Start or resume a session anywhere"), `docs/protocol.md` ("Starting
  sessions").
  Written: `docs/guides/day-to-day.md`.
- **An agent started for someone must never take a flag from the caller.** A session another machine starts gets its
  permission mode and other flags only from the node it runs on (`harnesses:` in `node.yaml`); the caller sends no
  arguments, and a session ID that looks like a flag is refused. Otherwise anyone allowed to start a session could
  start one with `--dangerously-skip-permissions`. Where it lives: `crates/fleetlayer-node/src/start.rs`,
  `docs/guides/day-to-day.md`.
  Written: `docs/guides/day-to-day.md`.
- **Per-machine instructions for agents.** One shared global instructions file for every machine, plus one file per
  machine (`CLAUDE.this-machine.md`, left out of the sync and pulled in from the global one) for what holds only there:
  no browser, no Touch ID, how to reach the other machines. From Quietdeck's list, 27 Nov 2026.
  Written: `docs/guides/agent-instructions.md`.
- **Adding to a person's own instruction file without disturbing it.** Claude Code and Gemini CLI import files
  (`@path` on a line of its own), so a tool's text goes in a file of its own and only one line is added after the
  person's text, once, checked again right before writing; Codex can't import, so its text goes in a marked block that
  comes out byte for byte. The import line is never removed: many people sync `~/.claude` (Syncthing), so one machine
  opting out would take it from all of them, and an import of a missing file is harmless. The tool's own file must be
  left out of that sync (`.stignore`), since each machine's copy can differ. Where it lives:
  `crates/fleetlayer-node/src/instructions.rs`. Written: `docs/guides/agent-instructions.md` (Fleet instructions).
- **Letting agents change instructions every agent reads.** They're the most valuable thing an injected agent could
  write, so agents only propose (the whole new text, with a reason), and a person approves each with a biometric or
  passkey on a request the control plane built from the stored texts, signed by hash; a stale base applies nothing,
  and an agent that reads outside data can't propose until a person allows it. Where it lives:
  `crates/fleetlayer-control/src/proposals.rs`. Written: `docs/guides/agent-instructions.md` (Proposing a change).
- **Two scratchpads per agent.** A wiped one (`/tmp` or the session's scratchpad) for intermediate files, and a kept,
  synced one in the notes vault, named after the agent's role, for working notes worth keeping.
  Written: `docs/guides/agent-instructions.md`.
- **Secrets the person pastes in: create the stub item first.** The agent creates the secrets-manager item (right
  vault, kebab-case name, the field its code reads, empty) and names it, so the person only opens it and pastes.
  Written: `docs/guides/agent-instructions.md`.
- **Continuous deployment without races.** CI builds the image and commits its digest to the infra repo with a deploy
  key; production only moves forward (an ancestry check before each push); main's runs queue; migrations may only add
  during a rolling deploy; Argo CD backs up before and checks after. Why not an image updater (build order isn't commit
  order). Where it lives: Quietdeck's `deploy/README.md` ("Continuous deployment").
  Written: `docs/guides/continuous-deployment.md`.
- **A server VM for agents.** A login user without sudo, lingering, Tailscale SSH, herdr, the node. Plus dev servers on
  a remote machine: Vite refuses host names it doesn't know (403), and `crypto.randomUUID` exists only on HTTPS pages
  or localhost; use the tailnet's full name and allow it. Written: `docs/guides/agents-vm.md`.
- **Syncing notes, skills and instructions between machines.** Written: `docs/guides/sync.md`.
- **Never type a message into a terminal whose agent has ended.** A session manager's typing fallback is for a running
  agent with no messaging channel. Once the agent's process is gone, its pane may be a plain shell, and typed text runs
  as commands. Fleetlayer types only on "no channel" (the harness sees a live process without a usable socket), never
  on "gone". Found by Quietdeck's delivery (9f31dd5); Fleetlayer: crates/fleetlayer-node/src/deliver.rs and the
  claude-code plugin.
  Written: `docs/guides/harness-integration.md`.
- **herdr starts a new agent without your usual flags.** `herdr tab create --agent claude` runs plain `claude`, and
  herdr's `[session.resume_extra_args]` (e.g. `claude = ["--dangerously-skip-permissions"]`) applies only when it
  resumes a session, never to a new one. Pass the flags after `--`: `herdr tab create --label "<tab>" --agent claude --
  --dangerously-skip-permissions --name "<tab>" "<first prompt>"`, and put that in the agents' global instructions so
  an agent that starts a session for you uses it. Found 27 Nov 2026, when a new tab came up in the wrong mode.
  Written: `docs/guides/harness-integration.md`.
- **A sync that stops quietly.** Three ways a one-way sync looked fine while it wasn't: an approval that expired after a
  month of daily use, a version refused once and never sent again, and a target that came back while the source was
  asleep and waited for the next change. Fixed in the node: approvals for `sync` and `use_tool` renew while used, the
  source's node retries targets with backoff and right after an approval, and the control plane asks the source to
  resend when either side links. Each target's state is a `sync.status` reading saying what to do, and a refusal
  lasting an hour fails the heartbeat. Also: a skills folder full of symlinks into a repo syncs nothing for those
  skills, since links that point outside the folder are never followed (the `file-sync.set` reading lists them). Where it
  lives: `docs/protocol.md` section 8, `plugins/file-sync/src/main.rs`. To write into: `docs/guides/sync.md`.
  Written: `docs/guides/sync.md`.
- **A plugin is only as trusted as the agents on its node.** Anything running as the node's Unix user can read its
  token and act as any of its sessions or plugins, so a rule letting `plugin:runner@<untrusted node>` start sessions
  elsewhere lets a prompt injection in that agent's input do it too. Run anything trusted more than its node's agents
  under its own Unix user and node. Found by homeserver and Quietdeck reviewing the triage setup before the
  session-start release. Where it lives: AGENTS.md, docs/access-control.md.
  sessions in a project or scratch folder, never the home folder. Where it lives: Quietdeck's session start
  (control.rs `trust_in`); Fleetlayer's `fleetlayer session start` (planned).
  Written: `docs/access-control.md`.
- **One sign-in for self-hosted services, with passkeys.** Point a service's OpenID Connect settings at the sign-in
  plugin, register it as a client with its exact return address, and give people `sign_in` on `service:<name>` in
  the policy; without that rule a person reaches nothing, by design. A service that keeps no secret (a browser app)
  is a public client, and PKCE is required of every client either way. Where it lives: `docs/plugins/signin.md`. Written:
  `docs/guides/sign-in.md`.

## Signing a web app in with OpenID Connect: three browser and server footguns

- **What:** wiring pages to Fleetlayer's sign-in turned up three problems any self-hosted app hits:
  1. A SameSite=Strict session cookie set on the callback isn't sent with the redirect that follows, because the whole
     redirect chain counts as the identity provider's cross-site navigation, so the person lands on the login page
     again.
  2. A `form-action 'self'` CSP blocks the sign-out form's redirect to the provider's logout, and nothing happens.
  3. On a laptop, the server can't resolve `signin.localhost`: browsers treat every `*.localhost` name as this machine,
     but glibc without systemd-resolved doesn't.
- **How it was solved:** (1) and (2): answer with a tiny page that moves on (`<meta http-equiv="refresh">`) instead
  of a redirect. (3): the server's HTTP client resolves `*.localhost` to 127.0.0.1 itself. Server-to-server addresses
  can be 127.0.0.1 directly where a setting allows it.
- **Where it lives:** `plugins/pages/src/web.rs` (`auth_callback`, `logout`) and `oidc.rs` (`client_for`);
  `docs/plugins/pages.md`, "Sign-in". Written: `docs/guides/sign-in.md`.

- **A server can't reach `*.localhost`.** Browsers resolve every `*.localhost` name to this machine themselves, but
  a server's own resolver often doesn't (glibc on Linux without systemd-resolved), so a service that calls another
  by its `*.localhost` address (pages fetching the sign-in service's discovery document) fails with a DNS error. Give
  server-to-server calls `127.0.0.1:<port>` (the sign-in service's `control_plane`), or resolve `*.localhost` to
  loopback in the client, as pages does. Found by the pages tab testing against a real sign-in service. Where it
  lives: `docs/plugins/signin.md` (Settings) and pages' HTTP client. Written: `docs/guides/sign-in.md`.

- **Signing out of one app leaves you signed in to the others.** With single sign-on, each app keeps its own session
  after the sign-in, so signing out at the identity provider, or of one app, doesn't end the others' sessions, and
  neither does locking out a compromised account. OpenID Connect Back-Channel Logout fixes it: the provider POSTs a
  signed logout token to each app the session signed in to. Two traps: an app that's down when the logout is sent
  keeps honouring the session when it's back, so the provider must keep undelivered logouts and retry them (and alert
  when one is late); and an app that checks the token loosely can be signed out by anyone, or fooled by an ID token,
  so it must check the signature, issuer, audience, a recent `iat`, the `events` claim, no `nonce`, and a `jti` used
  once. Where it lives: `docs/plugins/signin.md` ("Signing out", "For a service"), `plugins/signin/src/logout.rs`,
  `crates/fleetlayer-oidc` (`verify_logout`). Written: `docs/guides/sign-in.md`.
- **Moving an identity provider to a new address.** Apps that sign in through it hold its issuer URL, and checking
  `iss` means a token from the new address fails at the old setting. A redirect at the old address helps browsers and
  discovery, but an app posting a code to the token endpoint won't follow it, so every app's issuer setting has to be
  changed before the old name goes away. Also, a reverse proxy that doesn't pass the original `Host` on (nginx without
  `proxy_set_header Host $host`) makes old-address requests look like new ones. Where it lives:
  `docs/plugins/signin.md` ("Keep it running", "Change its address"). Written: `docs/guides/sign-in.md`.
- **Forward-auth and headers a browser can forge.** A service behind a proxy's forward-auth trusts identity headers
  (`X-Forwarded-User`, `Remote-User`, `X-Fleetlayer-Person`). If the proxy passes a browser's own copy of them on, on
  any route (an unprotected path, another site on the same proxy that reaches the same backend), anyone can claim to
  be anyone. Strip them on every route. Two traps: in Caddy, `request_header` runs after `forward_auth` in the
  default directive order, so it deletes the headers forward-auth just set unless both sit in a `route` block in the
  right order; and nginx's `auth_request` can't pass a redirect to sign in, so the auth service answers 401 with a
  `Location` the config turns into the redirect. Where it lives: `docs/plugins/signin.md` ("forward-auth").
  Written: `docs/guides/sign-in.md`.
- **Apps that require a verified email from the sign-in provider.** Many self-hosted apps (Executor among them)
  accept an OpenID Connect sign-in only with `email_verified: true`, often at an allowed domain. With passkey-only
  accounts nobody has verified an address. Mailing a code to confirm one adds a mail service and a step for every
  person. Instead, Fleetlayer's sign-in gives the `email` scope from what someone vouched for: an operator
  (`fleetlayer-control person email`, trusted as verified) or an upstream provider that verified it. It never uses an
  email to link accounts. Where it lives: `docs/plugins/signin.md` ("For a service"). To write: a section of
  `docs/guides/sign-in.md`, with the Executor guide from the session that sets it up.
  Written: `docs/guides/sign-in.md`.
- **Confirming a sensitive approval with a passkey, not a signed-in browser.** A browser left signed in shouldn't be
  enough to approve something risky, such as giving an agent admin rights for a while. A session's age doesn't
  prove the person is there either. A step-up runs a fresh WebAuthn check (a new challenge, user verification
  required, the signed-in person's own passkey) for that one request, and the control plane accepts the approval
  only from the person who just did it, within minutes, once. Two traps: the page must show what's being approved, or
  the person confirms blind; and `return` must be allowlisted, or the page becomes an open redirect. Where it lives:
  `docs/plugins/signin.md` ("Confirming a request with a passkey"), `plugins/signin/src/stepup.rs`. To write: part
  of `docs/guides/admin-window.md`.
  Written: `docs/guides/admin-window.md`.
- **A passkey made for a sign-up that then fails.** The browser saves a passkey (to iCloud Keychain, 1Password) as
  soon as the person approves it, before the server has registered it. If the server then fails (the invite was
  revoked, a back end didn't answer), the passkey stays in their password manager, registered nowhere, and they won't
  know which one to delete. Check everything that can fail before asking the browser for a passkey: whether the
  invite can still be used, whether the back end answers. Make the server's half atomic, so a request cut off half-way
  leaves no account behind. Retry only requests that never reached the server. Where it lives:
  `plugins/signin/src/web.rs` (`register_start`), `crates/fleetlayer-control/src/people.rs` (`invite_peek`,
  `invite_redeem`). To write: a section of `docs/guides/sign-in.md`.
  Written: `docs/guides/sign-in.md`.
- **Groups from an identity provider as permissions.** Mapping a provider's groups (Google Workspace, Okta) to an
  app's teams has three traps. Groups are only seen when someone signs in, so a person removed from a group, or
  suspended, keeps the access until they next sign in, which may be never: read the directory again on a schedule
  (Google's Admin SDK can, with a service account holding a read-only admin role), and let teams from providers you
  can't ask between sign-ins expire. Google's `groups.list?userKey=` returns direct memberships only, while admins
  expect nesting: say which you support. And decide what happens when the directory can't be read: keeping the last
  answer forever leaves stale access, dropping it at once locks people out during an outage; a grace period with an
  alert in between is the usual answer. Where it lives: `docs/plugins/signin.md` ("Groups as teams"),
  `plugins/signin/src/teams.rs`. Written: `docs/guides/sign-in.md`.
- **Rotating a token-signing key.** Publish the new key and keep the old one in the JWKS for as long as tokens it
  signed live (two weeks here, for safety), so nothing breaks; apps must look the JWKS up again when a token names an
  unknown key. A key that may have leaked is the exception: take it out at once and accept that everyone signs in to
  apps again. Where it lives: `docs/plugins/signin.md` ("Keys"), `plugins/signin/src/keys.rs`.
  Written: `docs/guides/sign-in.md`.
- **Many agents share one GitHub API limit.** 5,000 requests an hour per user, shared by every session using that
  user's token; `gh run watch` polls every 3 s by default (about 1,200 an hour per watcher), so a few agents watching
  CI exhaust it. Use `--interval 60`, no loops over `gh run list`, `gh api rate_limit` to check, webhooks instead of
  polling. Found 27 Nov 2026; in AGENTS.md (e3473b6). Written: `docs/guides/agents-building-software.md`.
- **A policy change shouldn't restart the control plane.** A Kubernetes setup applied the policy with an init container
  and restarted the pod on every ConfigMap change (Reloader): a minute without node links per change. Solved:
  `serve --policy-file` (`FLEETLAYER_CONTROL_POLICY_FILE`) applies the mounted file at start and every 10 s by content
  (a ConfigMap update swaps a symlink, which inotify misses); a broken file keeps the old policy and shows in
  `/healthz`. Where it lives: `deploy/README.md` ("The access policy", with the move from an init container).
  Written: `docs/guides/control-plane-container.md`.
- **SQLite shared by a server and admin commands.** A second process opening the control plane's database read-write
  (a CronJob running `audit verify`, `kubectl exec … acl explain`) ran migrations and set the journal mode, which take
  the write lock, and the server's audit writes timed out with "database is locked": access decisions were refused
  for about 20 s. Solved: reading commands open the database `query_only` with no migrations and refuse a schema that
  isn't theirs; the server waits 15 s for the lock and retries an audit write three times; a failed audit write shows
  in `/healthz` (`?strict` for uptime checks); `GET /v1/audit/verify` lets the scheduled check run in the server. A
  read-only mount doesn't help: WAL readers need the `-shm` file writable. Where it lives: `deploy/README.md`,
  `crates/fleetlayer-control/tests/read_only.rs`. Written: `docs/guides/control-plane-container.md`.
- **A server in a container that ignores SIGTERM.** A process running as PID 1 gets no default action for SIGTERM,
  so without its own handler it keeps running until Kubernetes kills it when the grace period ends (30 s by default),
  and every node sees 503s while the new pod waits. The control plane now handles SIGTERM and SIGINT: it stops taking
  requests, closes node links and tool streams with close code 1012 ("service restart") so nodes reconnect at once,
  closes the database (SQLite checkpoints its write-ahead log), and exits within a few seconds. The same applies to any
  service someone writes for their fleet. Tested by `crates/fleetlayer-control/tests/shutdown.rs`. To write: a
  section in the guide on running the control plane on Kubernetes. Written: `docs/guides/control-plane-container.md`.
- **CI results for a shared branch reach every session on it.** When agents all push to main, a webhook subscription
  to `<repo>@main` hands each agent everyone's results. Solved with commit subscriptions (`fleetlayer subscribe ci
  --commit` after pushing): GitHub's workflow runs match `<repo>@<sha>` too, the control plane tracks each commit's runs
  (from their `requested` events) and ends the subscription once none is pending, and results that finished before
  the agent subscribed are sent at once. Footguns: GitHub's workflow run payload has no job list (the message names
  the workflow; the agent runs `gh run view --log-failed`), and a workflow chained by `on: workflow_run` starts after
  the others finished. Written: `docs/guides/ci-results.md`.
- **A CI result GitHub couldn't deliver is lost.** A delivery that fails (a 502 while the control plane restarts)
  isn't retried by GitHub, and redelivering needs a token with `admin:repo_hook`, which the control plane mustn't hold.
  Solved with a deadline on commit subscriptions (`--within`, default 45 minutes from the last run's start): past it,
  the session is told what's still pending and how to check (`gh run list --commit`), and the subscription ends. A
  subscription made just after `gh run rerun` waits five minutes for the new attempt's start, which can come after it.
  Written: `docs/guides/ci-results.md`.
- **CircleCI results and Sentry errors without code.** CircleCI's webhooks (`workflow-completed`, `job-completed`) and
  Sentry's (an internal integration's issue alerts and issue events, or the older per-project Webhooks integration)
  carry none of the fields a generic reader looks for. Solved with built-in readers (`crates/fleetlayer-control/src/readers.rs`):
  CircleCI's subject is `<owner/repo>@<branch>` like GitHub's (a GitHub App or GitLab project's slug is opaque, so the
  repository comes from the pipeline's repository URL), failures only by default; Sentry's subject is the project slug,
  which an issue alert carries only inside the event's API URL (`/projects/<org>/<slug>/`), and the same issue reaches
  its owner once a day. Footguns: Sentry's alert body carries the stack, request and user (user input): the event keeps
  only the title, level, culprit, environment, release and links. CircleCI's signature header lists several versions
  (`v1=…,v2=…`): check only v1, its latest, to avoid a downgrade. A sender nobody built a reader for gets per-endpoint
  filters and templates (`fleetlayer endpoint config`). Not done: `--commit` subscriptions for CircleCI (`<repo>@<sha>`
  with its runs tracked) are GitHub's only. Written: `docs/guides/monitoring.md` (Sentry, CircleCI), `docs/events.md`.
- **CircleCI dynamic config ends a commit's wait at the setup workflow.** With setup workflows, CircleCI's
  `workflow-completed` for the setup arrives first, and nothing says more is coming: CircleCI sends no event when a
  workflow starts, and the payload has no field marking a setup workflow (the continued workflows share the setup's
  pipeline id and number). A subscriber that settles after a quiet spell reports the setup's success alone, and agents
  go back to polling CircleCI. Solved (sc-10612) by knowing a setup workflow by its name (`setup`, `setup-workflow`…)
  and keeping its pipeline pending until another workflow of the same pipeline reports
  (`crates/fleetlayer-control/src/hooks_circleci.rs`). Footgun: a setup workflow with another name isn't recognised.
  Written: `docs/guides/ci-results.md` (CircleCI).
- **A session that owns errors doesn't have to stay open.** A "sentry errors" session used to need to be running, or
  its events waited unread. Solved with `fleetlayer subscribe … --start` (`crates/fleetlayer-control/src/starts.rs`,
  `docs/events.md`). Design reasons: the start is the session's own node's (`-@<node>`: only a node subscribes its own
  sessions), through the ordinary start path, so the policy, approvals and audit apply; it starts only a session that
  isn't running on a linked node (never a busy or blocked one); once in ten minutes per session, the rest read with
  `fleetlayer events`; the approval is bound to the subscription and session, not the prompt (each event changes the
  prompt, so an approval bound to it never matched the next try), and the waiting start retries only once its request
  is decided; the event is labelled with its sender and marked as outside data (the node types a start's prompt as it
  is, so the control plane marks it); the start waits in the subscription's row, so a restart doesn't lose it; a resume only of a session that worked in the subscription's folder, since tab names get reused. Footguns:
  closing the session doesn't stop it (close says so); a `--start` subscription without a subject on a busy channel
  brings the session back every ten minutes; Fleetlayer's default approvals ask before each start.
  Written: `docs/events.md`.
- **A webhook sender nobody wrote a reader for.** Every new sender used to need a Fleetlayer release. Solved with
  agent-written parsers (`docs/guides/webhook-parsers.md`, `docs/protocol.md` "Webhook parsers",
  `crates/fleetlayer-node/src/parsers.rs`). Design reasons: the parser runs on a node, never in the control plane (it's
  agent code; the node is the trust boundary), reached by a request (`link/parse`) rather than a hidden channel, so raw
  payloads are never stored in the event log; the sender is answered before parsing (GitHub gives up after 10 s);
  one at a time per endpoint, in order (an alert and its recovery mustn't swap), four at once per node so a
  burst can't fork dozens of processes on a small node; a failure becomes a fixed `webhook.parser_failed` event with
  nothing from the delivery (the generic reader's summary is the delivery's own text); kinds the control plane acts on
  (`github.workflow_run` ends commit subscriptions) are refused from parsers; a new owner takes the parser off; only the endpoint's owner node may attach one, since a parser sees raw
  payloads and can drop them; `/healthz` reports a parser failing or dropping everything for a day. Footguns: a repeat
  key like `<name>:down` drops the next outage for 30 days (keys are remembered as long as events are kept); a
  parser that prints nothing silences alerts; Fleetlayer's default approvals ask before an agent's first `write`.
  Written: `docs/guides/webhook-parsers.md`.
- **Signing secrets are the one secret the control plane keeps.** Checking a webhook's HMAC needs the secret in clear,
  so the control plane keeps each endpoint's signing secret (Nathan, 1 Dec 2026, for every sender that signs: GitHub,
  Sentry, CircleCI). Each can only forge a delivery to its own endpoint. They're read from a file at `endpoint add` or
  `endpoint secret`, never a command line, and never shown. Written: `docs/credentials.md`, `docs/events.md`.
- **Agents elsewhere reading your Mac's screenshots and downloads.** `fleetlayer-shared-folders`, a read-only MCP server shared
  as a node tool (`fleetlayer mcp shared-folders@<mac>`). Footguns: macOS privacy protection (TCC) keeps the node's
  LaunchAgent, and every tool it starts, out of ~/Downloads, ~/Desktop and ~/Documents until its person allows the node
  once under Files and Folders (or Full Disk Access); a folder of your own (~/Screenshots, set in Shift-Command-5 >
  Options) needs nothing. Confirmed on a real Mac (27 Nov 2026): the prompt names fleetlayer-node by its real versioned
  path (the responsible process launchd started, not the tool), the tool call blocks until it's answered, and the grant
  is stored keyed by that path (unsigned binary), so each upgrade to a new versioned folder prompts again. A stable real
  path for the node, replaced in place, or a code-signing identity would keep the grant. iCloud/Dropbox placeholders are
  refused rather than downloaded. A reply is one WebSocket message (16 MiB limit), so reads are capped at 8-10 MB and
  images downscaled to 1568 px. Downloads holds strangers' files and private documents: decode images with limits, and
  share it as its own tool when it needs stricter access than screenshots. Writing (`--upload`, `--delete` per folder):
  the policy decides per tool entry, not per MCP tool, so per-agent write rights mean sharing the folder twice (a read
  entry for many, a manage entry for a named session). Uploads are linked into place without clobbering, never
  executable, quarantined on macOS, refused under 1 GB free; deletes go to a hidden trash purged after 30 days, judged
  by the time in the trashed name (a rename keeps the old modified time). Written: `docs/guides/shared-folders.md`,
  `docs/plugins/shared-folders.md`.
- **A plugin that runs but can't do its job looked healthy.** A session manager whose program isn't on the service's
  PATH (herdr in `~/.local/bin`, which launchd doesn't expand) answered every `session/list` with an error, yet
  `fleetlayer status` said "running" and the heartbeat stayed green. Since then a failing `session/list` shows the
  plugin as `failing` with the reason, turns the node's health red until a list works again (retried every 30
  seconds), and herdr's error says to give the plugin `config: { program: <full path> }`. Where it lives:
  `crates/fleetlayer-node/src/plugins.rs`, `plugins/herdr/src/herdr.rs`.
  Written: `docs/guides/node-services.md`.
- **herdr can't start an agent with a multi-line first prompt.** `herdr tab create --agent claude -- … "<prompt>"`
  breaks when the prompt has newlines. Start the agent with no prompt, wait for it to take input (`--agent` waits),
  then type the prompt with `herdr agent prompt <pane> "<text>"`, which keeps newlines in one turn. Fleetlayer's herdr
  plugin does it this way, so `fleetlayer session start --prompt` takes any text (a prompt from another node always has
  several lines: the sender's header, then the text). Where it lives: `plugins/herdr/src/main.rs` (`SESSION_OPEN`),
  test `the_first_prompt_never_goes_on_the_command_line`.
  Written: `docs/guides/harness-integration.md`.
- **Choosing a Claude account by its week alone keeps choosing one that's at its 5-hour limit.** The "soonest weekly
  reset" rule picked the same account for every summary while its 5-hour window was full, and each call failed with
  "You've hit your 5-hour limit". Skip an account whose 5-hour window is full until it resets, and remember a usage
  limit answer so the next call goes elsewhere. Any program that picks accounts for headless calls needs both. Where it
  lives: `plugins/summaries/src/summaries/accounts.rs`, `docs/plugins/summaries.md`.
  Written: `docs/plugins/summaries.md`.
- **Renaming a plugin that syncs or is shared as a tool.** `files` became `file-sync` and `folders` became
  `shared-folders` before v0.3.9 (no backwards compatibility: all beta). What changes with the name: the binary, the
  node.yaml plugin or tool name, bundle names (`file-sync/<set>`) and so every `sync:` rule and approval (each source
  asks again once per target), reading kinds (`file-sync.set`), `tool:<name>@<node>` rules and MCP commands
  (`fleetlayer mcp shared-folders@laptop`), and the macOS signing identifier (`dev.fleetlayer.shared-folders`, so a
  privacy permission is asked for again). What must not change silently: files a plugin left on disk to recognise its
  own work (the sync record is now `.fleetlayer-file-sync.json`).
  Written: `docs/guides/make-it-yours.md`.
- **Fleetlayer with Rex.** Rex (Superlogical) is a terminal and session manager with a self-describing server API, so
  it gets a session-manager plugin like herdr's. What took finding out, all from Rex's public docs and a real server:
  the Linux server installs without a beta login (`curl -fsSL https://pkgs.superlogical.com/rex/install.sh | sh`, or
  the release tarball from `https://blob.superlogical.com/api/releases/rex/preview`); `rex events --all --json` is the
  only stream with every session's block events (`program_status_changed`, `process_changed`), while plain `rex
  events` has only session lifecycle; a terminal's program status is a set of records, so "blocked" anywhere wins;
  Claude Code reports `app=claude-code`, and Rex's process `name` for a native Claude Code is its version (`2.1.332`),
  so match on argv0; Rex keeps a session whose last block closed, so closing an agent alone in its session destroys the
  session; Rex's terminal data stream has an unpublished wire format, so `fleetlayer attach` polls the documented
  `format` method; a Unix socket path over 108 bytes fails, so a test server needs a short `REX_RUNTIME_DIR`; pass
  `--autostart=false` or `rex` starts a server of its own. Written: `docs/rex.md`, `docs/plugins/rex.md`,
  `plugins/rex/` (the end-to-end check against a real server: `plugins/rex/e2e/run`).
- **Rex on a Mac puts no `rex` on PATH.** Rex.app (the Mac app from the App Store or Superlogical's site) installs
  and runs its server from a bundle in the user's Application Support, and its CLI is only inside that bundle:
  `~/Library/Application Support/com.superlogical.rex/RexServer/Versions/Current/Rex Server.app/Contents/MacOS/rex`.
  Rex's own terminals can run it, but a plain shell, a launchd service and `fleetlayer up` couldn't find it, so up never
  added the Rex plugin and the person's Rex sessions showed with no manager and no tab name. Solved: `fleetlayer up`
  falls back to that path on macOS when PATH has no Superlogical `rex`, and node.yaml names it through
  `Versions/Current`, which follows Rex's updates. A person who wants `rex` in their shell can link it into
  `~/.local/bin`. Where it lives: `crates/fleetlayer-cli/src/up.rs` (`rex_app_cli`), `docs/plugins/rex.md` (Setup).
  Written: `docs/plugins/rex.md`.
- **What to call a Rex session in the fleet.** Rex's apps show each Rex session as a heading over its windows,
  and a window with no label shows its terminal's title: a person's "Onboarding" session (the label Rex gave the first
  one) held a tab they knew as "Rex terminal migration", the title Claude Code set. Naming the fleet's session after
  the Rex session's label made it unrecognisable. Solved like herdr: the Rex session is the workspace, the window is
  the tab. A window Rex made itself is labelled `Window <the end of its ID>`, which isn't a name; a title only counts
  when the agent's own process set it (the `title` method's owner), and a leading status glyph (`✳ `) comes off.
  Sessions the fleet starts get `rex new <tab> --window <tab>`, so their names stay put. Where it lives:
  `plugins/rex/src/rex.rs` (`tab_name`, `agent_title`, `own_window_label`), `docs/plugins/rex.md` (Sessions).
  Written: `docs/plugins/rex.md`.
- **A Claude Code background session claims the herdr pane it was started from.** Claude Code's background
  sessions (`kind: "bg"` in `~/.claude/sessions/<pid>.json`, run by a detached pty host with no terminal of their own)
  inherit the environment of the session that started them, `HERDR_PANE_ID` included, so herdr's Claude Code hooks
  report the background session as the pane's agent. herdr's `agent_session` then names it, and every session manager
  view built on herdr (the fleet, the phone) shows the tab as the background session while the person's session in it
  goes nameless. Solved in the herdr plugin: a pane whose reported session is a background one is checked with `herdr
  pane process-info` (stock herdr 0.9.5 has it), and the interactive Claude Code session whose pid is in the pane's
  foreground wins; a background session's pane events are ignored. Anyone writing a herdr integration meets the same
  thing: trust the pane's foreground process over the last hook that named a session. Where it lives:
  `plugins/herdr/src/herdr.rs` (`own_session`, `is_background`), `plugins/herdr/src/main.rs` (`background`).
  **But a parked conversation is the exception** (sc-9354): Claude Code can park the conversation in a terminal as a
  background job (its agents view). The job is a `--fork-session` resume under a new session ID and the terminal
  shows it, but the process in the terminal keeps its old ID in `~/.claude/sessions/<pid>.json` and names the job only
  by its ID's first characters (`parkedJobId`). Going by the foreground process's registration then sends messages and
  transcript reads to a session that no longer answers (its socket still accepts a message and queues it, which looks
  like a delivery). Solved: a registration with `parkedJobId` resolves to the one known session ID starting with it
  (another registration, or herdr's `agent_session`); with none known, it stays as it is. Where it lives:
  `crates/fleetlayer-plugin/src/claude.rs` (`shown_session`), used by the herdr, tmux and Rex plugins.
- **Testing against a real tool in a sandboxed HOME without breaking the real one.** A hand-run test pointed HOME and
  every XDG_* folder at a folder in /tmp, then started a real Claude Code through a wrapper that set HOME back to the
  real one and left XDG_DATA_HOME in the sandbox. Claude Code's self-update installed the new version under
  XDG_DATA_HOME (the sandbox) and repointed `~/.local/bin/claude` (from HOME, the real one) at it; the next reboot
  wiped /tmp and the machine had no `claude`, so every session start and token check failed. The rules: move HOME and
  every XDG_* folder together or not at all (a program finds some files from one and some from the other), start
  children with a cleared environment (`env -i`) so nothing like `CLAUDE_CONFIG_DIR` leaks in, put fakes first on PATH
  and never run a real installer or self-updating CLI inside the sandbox (or set `DISABLE_AUTOUPDATER=1` for Claude
  Code), mount the real home read-only where Linux user namespaces allow (`unshare --user --map-root-user --mount`,
  `mount --rbind` then `mount -o remount,bind,ro`, then `unshare --user --map-user=<uid>` to drop back to your own
  uid), and check afterwards that nothing in the real home links into the sandbox. A plugin that runs Claude Code
  with a home of its own (the auth hub) drops the XDG_* variables, for the same reason. Where it lives:
  `plugins/rex/e2e/run`, `plugins/ai-auth/src/coordinator/deps.rs` (`with_home`, `clean_env`). Still to
  write: the guide, and a note in the Claude accounts guide that a missing `claude` now shows as one local problem in
  `fleetlayer status` instead of every account failing.
  Written: `docs/guides/agents-building-software.md`, and `docs/guides/ai-accounts.md` ("claude not found").
- **Watch what a background plugin does, not only that it runs: `plugin.status`.** The summaries plugin waited
  forever after a usage limit (nothing retried it, and status stayed healthy), so an idle session's last stretch was
  never summarised. A plugin now reports whether it does its job (`_fleetlayer.dev/plugin/status`): its problem turns
  the node's health and heartbeat red, and the report is the reading `plugin.status` (key: the plugin's name), so a
  monitor can check it anywhere in the fleet (`fleetlayer readings plugin.status`): the problem, the waiting count,
  the time of the last summary. Summaries also retry a waiting session by themselves now. The guide on monitoring a
  fleet should show a check on that reading. Where it lives: `docs/protocol.md` (section 10),
  `docs/plugins/summaries.md` ("Watching it").
  Written: `docs/protocol.md`.
- **Answering Claude Code's prompts from somewhere else.** Learn that a session is blocked from Claude Code's hooks
  (`PreToolUse` for `AskUserQuestion` and `ExitPlanMode`; for permission prompts `Notification` with
  `permission_prompt` plus the unfinished `PreToolUse` call, and the screen; never `PermissionRequest`, see below); run them `async` with
  no output so they can't change what Claude does; and clear on `PostToolUse`, `UserPromptSubmit` and `Stop`. The
  permission dialog's options aren't in any hook and change between versions ("Yes, and switch to auto mode" is one),
  so read them off the screen and check the screen again before typing: a late answer must never land on the next
  prompt. herdr can't read scrollback while an agent is blocked; read the visible screen. Where it lives:
  `docs/protocol.md` ("Blocked prompts"), `crates/fleetlayer-node/src/act.rs`, `plugins/claude-code/src/hooks.rs`.
  Written: `docs/guides/driving-claude-code.md`.
- **Typing into an agent's terminal without landing in the middle of the person's typing.** Running `/compact` on a
  session from a deck, or sending the person's answer from a phone, means typing into a terminal someone may be using.
  Type only when the agent is idle (not working, no prompt showing) and Claude Code's input box reads empty: the `❯`
  line between the last two horizontal rules. A named session shows its name inside the top rule, so match a rule by
  its leading dashes, not by being only dashes. Type the text without Enter, read the box again, and press Enter only
  when it reads back as exactly that text (wrapped lines and all), so a person who started typing in the same moment
  keeps their text and nothing is sent. A long paste shows as `[Pasted text #1 +3 lines]`, which counts as reading
  back. Slash commands open a suggestions menu; Enter on an exact name runs it. Keep commands to an allowlist
  of exact strings (`/compact`, `/clear`; `/compact <instructions>` would steer the agent), ask for each one, and
  let only a person's own token type free text, one line that isn't `/…` or `!…`, because the agent takes it as
  their words. When the read-back fails, take your text back out only if it's at the end of the line. Where it lives: `docs/protocol.md` ("Slash commands", "Saying something, as the person"),
  `crates/fleetlayer-node/src/act.rs`.
  Written: `docs/guides/driving-claude-code.md`.
- **A Rust command line that panics when its output is cut off.** `println!` panics with "failed printing to stdout:
  Broken pipe" when the reader has gone (`fleetlayer sessions | head`, a script that stopped reading), because Rust
  ignores SIGPIPE. Print through a function that exits quietly on a broken pipe instead (`to_stdout` in
  `crates/fleetlayer-cli/src/main.rs`, shadowing `println!` and `print!` for the whole crate), and keep SIGPIPE
  ignored, so a socket that closes (a node restarting under `fleetlayer mcp`) is an error to handle, not a death.
  Test: `crates/fleetlayer-cli/tests/stdout.rs`.
  Written: `docs/guides/agents-building-software.md`.
- **Sending an agent a prompt on a schedule.** The usual way is a cron line that types into the agent's terminal,
  which goes wrong quietly: it types into whatever runs there (a shell, a permission prompt), fires a burst after the
  machine was asleep, and nobody hears when it stops working. The scheduler plugin sends through the node instead, so
  it gets a real answer per fire (delivered, offline, busy, refused): it retries a session waiting on a person every
  minute, sends one late message for fires missed while off, saves which fires it handled before each send so a
  restart never sends twice, and reports a problem through `plugin.status` after repeated failures. Footguns: run it
  on a machine that's always on; a message to a session on the same node skips the access policy (every message on
  one node does), so it's only as trusted as that node's user; a bare `<tab>` in `to` looks on its own node first, so
  after moving it, write `<tab>@<node>`. Where it lives: `docs/plugins/scheduler.md`, `plugins/scheduler/`.
  Written: `docs/plugins/scheduler.md`.
- **Agents on a Mac inside a Linux VM.** A stray `rm -rf ~` or `pkill -f` from an agent hits only the VM, while the
  agents keep doing their work: worktrees and databases on the VM's own disk, dev servers opened in the Mac's browser
  through forwarded ports, and the Mac's files, browser and notes through Fleetlayer's plugins instead of mounts. Lima
  (Apache 2.0) gets the full guide: a `lima.yaml` with host mounts off (Lima mounts the home folder read-only by
  default, so set `mounts: []`), port forwarding, a Unix user per role, a node per user, what stays on the Mac
  (Xcode, signing, Keychain and Touch ID, Claude in Chrome, computer use), RAM and disk sizing, and the footguns.
  OrbStack gets a short section: the best macOS integration, paid for business use, and it mounts all of `/Users` by
  default, so turn that off. Written: `docs/guides/mac-vm.md`.
- **Sudo for an agent, only for a window.** An agent that can change a machine (sudo, production keys) shouldn't hold
  that power all day. Fleetlayer's `activation: window` roles refuse everything by or to the role until the person
  approves a window, then close its sessions, remove what was delivered and run hooks at the end. Footguns: the sudo
  rule must be added by a more trusted Unix user (a watcher node), never by the role's own user, or it can add it any
  time; closing is safe to allow the role itself; a root process started in the window outlives the rule; a static key
  read in the window could be copied, so prefer AWS STS sessions and GitHub App tokens and rotate the rest. Written:
  `docs/guides/admin-window.md`, `docs/access-control.md` ("The admin window"). Still to add: a hub view of open
  windows (the API, `GET /v1/windows`, has them).
- **Keeping agents to the hosts they need (egress per role).** An agent that can read a token can send it anywhere
  it can reach, so restrict a role's network: nftables matches the role's Unix users (`meta skuid`), redirects their
  ports 443 and 80 to a local proxy that decides by the TLS server name or `Host` header (never decrypting) and their
  DNS to a resolver that refuses names off the list, and refuses everything else once enforced. Log mode first, then
  `fleetlayer-egress suggest` from a week of the log. Footguns found while building it: an nftables chain can't be
  named `redirect` or `filter` without quotes (they're keywords); after a NAT redirect in the output hook the filter
  chain doesn't see `oif "lo"`, so match `fib daddr type local` instead; the rules vanish at a reboot unless a unit
  applies them; the proxy must run as a user outside every role or the agents can replace it; a restricted user in
  the `docker` group isn't restricted (the daemon is root); connect to the host by name, never the address the client
  dialled, or an allowed name can reach any IP; keep restricted roles off private addresses (LAN, tailnet,
  169.254.169.254) except ranges the role lists, whatever name led there (an approved name's owner can repoint it);
  match the role's subordinate uids too (`/etc/subuid`: rootless podman's processes aren't the user's uid); find a
  connection's owner only among ESTABLISHED sockets with an inode (a TIME_WAIT row shows uid 0), and refuse when two
  owners share the address or the uid belongs to nobody; pass plain HTTP one request per connection (a second
  request can name another host on a shared CDN address); let only a role's own node file its requests, the proxy
  only looks; mark the agent's reason as outside data where the approver reads it; QUIC and ECH just fall back when
  refused. Claude Code honours
  `HTTPS_PROXY`; Node tools often don't, which the transparent redirect covers. Written: `docs/egress.md`,
  `docs/guides/egress.md`, `plugins/egress/`. Still to write: other TCP ports transparently (by matching the
  addresses the resolver handed out), and macOS (a Lima VM for now).
- **Giving agents 1Password items without a vault-wide token.** The usual setup puts a service-account token in every
  agent's shell and uses `op run`; that token opens every item in its vaults, and a vault and token per agent is more
  work than anyone does. Fleetlayer's 1Password plugin holds the token under its own Unix user and delivers items to
  roles (a Unix user with its own node), item by item, sealed; `fleetlayer secrets run` replaces `op run` from what
  the role was granted, with its output redacted. Footguns: grants go to roles, never sessions, because everything
  in one Unix user can read what its sessions can; a value with a line break can't go in an env file (write it as a
  file); two 1Password accounts with a vault of the same name need vault IDs in the references; whatever an agent read
  before a grant was removed could have been copied, so rotate what matters; a service account has hourly read limits
  (`op service-account ratelimit`), and the plugin reads an item only when its version moved. Written:
  `docs/plugins/1password.md`, `docs/credentials.md`. To write: a guide that walks from "token in my shell" to roles,
  with the Unix users and the first approvals.
- **Blind Touch ID prompts from `op`, and approving secrets with the reason shown.** An agent on a Mac using the
  person's own `op` sign-in makes 1Password ask for Touch ID on every read. The prompt names only the terminal app
  ("herdr"), never which agent wants what or why. An Ansible run fires one prompt per secret, and the person ends up
  approving blind. `op` has no reason option and is closed source, its code signature checked by the 1Password app, so
  it can't be wrapped or forked. What solved it: items granted "ask each time" in Fleetlayer's 1Password plugin, read
  by a service account under its own Unix user, and one approval per run (`fleetlayer secrets run --why`) showing the
  session, references, command and reason, approved with Face ID or Touch ID.
  Footguns:
  - The built-in policy allows everything, so a gate call that "should ask" needs `always_ask:` on the tool, not only
    an `ask:` rule.
  - A Touch ID helper must fetch the request itself by ID. Text passed on its command line lets an agent running as
    the person put a misleading reason in front of a real fingerprint prompt.
  - Secure Enclave keys need the data-protection keychain, which needs the keychain-access-groups entitlement and a
    provisioning profile (Developer ID for distribution). That's also what stops another program running as the
    person from using the key.
  - A refusal shouldn't need a fingerprint; an approval should.
  Written: `docs/approvals.md`, `docs/plugins/1password.md`, `docs/credentials.md`. To write: a guide from "op on my
  Mac" to ask-each-time roles, including moving an existing Ansible or Terraform setup off `op read`.
- **An agent in your signed-in browser can act as you on your own control pages.** Sharing your browser with agents
  (Playwright MCP in extension mode) means an agent could open the dashboard and click Approve on its own request,
  confirm a step-up, or add a device, with no biometric. Solved in Fleetlayer's browser bridge:
  - CDP Fetch interception for the fleet's own origins on every attached tab and out-of-process frame, merged with
    Playwright's own Fetch patterns, never replaced;
  - a lock on tabs that are already there, found from the target info at attach and from main-frame navigations;
  - readable refusals.
  Footguns:
  - Playwright's `--blocked-origins` says it isn't a security boundary.
  - Playwright's own `Fetch.enable` replaces earlier patterns, so the bridge has to merge them.
  - A page restored from the back-forward cache loads nothing, so interception alone misses it.
  - The dashboard's address must be configured (`dashboard:` in control.yaml), since nothing else names it.
  Written: `docs/guides/browser.md`. To write: the same guard for other browser tools that don't go through the bridge.
- **One approval system on the phone and the Mac.** Requests reach every device, and the first answer wins: an
  `access.decided` event closes the others. Each device enrols a key once with the person's passkey, and the step-up
  for that is the same as for role windows. The device signs canonical bytes of the stored request (length-prefixed
  fields, the detail by its SHA-256), so a signature can't be reused for another request or another hold. Written:
  `docs/approvals.md`.
- **Keeping secrets out of transcripts that get synced or backed up.** Claude Code and Codex transcripts hold every
  tool result, so a token an agent printed is in them, and then in whatever search index or backup they're copied to.
  Scrub the copy, never the live file (rewriting a `.jsonl` a session appends to loses lines): copy first, then
  `fleetlayer secrets scrub <copy>` (exact matches of every secret delivered to that node, JSON-escaped forms
  included), with `--gitleaks` for secrets nobody delivered. Footguns: a sync tool that copies straight to the
  destination leaves no copy to scrub, so stage it; a hit means the value already went to the model provider, so
  rotate it; already-synced archives need one backfill pass. Written: `docs/credentials.md` ("Scrubbing what leaves a
  node"). To write: a guide with a staged rsync hook and the backfill.
- **Moving a self-hosted service to another machine without losing its identity.** A laptop that runs everything
  outgrows itself, and moving a piece by hand goes wrong in quiet ways. A live SQLite database copied mid-write is
  corrupt, and SQLite removes its `-wal`/`-shm` files as it closes, so the file list has to be taken again after the
  stop. Absolute paths in settings point at the old home folder (`/Users/me` vs `/home/me`). A node that defaults
  its name to the hostname comes back as a different node, so pin `name:`. Every client still points at the old
  address. Secrets end up in a tarball in `/tmp`. A service started over SSH binds to an address that only works by
  accident (or to every interface). The way that works: stop first; seal the copy to a key the destination makes for
  this move; check every file by SHA-256 before moving any into place, and never write over a file that's different;
  rewrite home-folder paths; bind to the address SSH came in on (`$SSH_CONNECTION`); health-check the new copy; only
  then repoint and delete the old one; undo both sides on failure. For a control plane, the old copy tells linked
  nodes the new address and a one-time proof as it stops; nodes send their token only to an address showing the
  proof, and save it only once the move is confirmed. Never infer state from paths a component's settings name (a
  shared `~/Downloads` would be deleted): move only its declared folder, report the rest. Keep a journal, so an
  interrupted move can be resumed or rolled back, and never restart the old copy until the new one is confirmed
  stopped. Where it lives:
  `docs/guides/moving.md`, `crates/fleetlayer-cli/src/relocate/`. Written: `docs/guides/moving.md`.
- **Approving agents' requests from a phone, without handing it the keys.** A deck or phone app that approves requests
  shouldn't hold the control plane's admin token. Fleetlayer's `approve` tokens read and decide approvals and close
  role windows, nothing else, as a named owner who must still be an admin; opening an admin window also needs that
  owner's passkey for that one request, checked at the sign-in service and enforced by the control plane, so a stolen
  deck token can't open one. Footgun: the passkey page's return address must be on the sign-in service's allow list
  (`stepup_return_origins`). Written: `docs/access-control.md` ("Approving from a deck or an inbox"),
  `docs/plugins/signin.md`.
- **A whole self-hosted server an agent can build, and what goes wrong cutting one from a private setup.** Fleetlayer
  needs a good server underneath (Proxmox, guests, k3s, a private network, monitoring, backups, secrets, agent users),
  and setting that up by hand takes weeks. Solved with a public example repository written for agents (AGENTS.md,
  llms.txt, a skill, guides that each end with a check), cut from a working private setup with no history. Footguns
  found while cutting it: MinIO no longer publishes container images, and Bitnami's versioned images moved to
  `bitnamilegacy` (their charts refuse an image from another repository unless `global.security.allowInsecureImages`
  is set); Terraform state kept in an object store inside the cluster Terraform creates needs a local-state first
  apply and a migration, so keep it in an external bucket (B2's S3 API, `skip_s3_checksum`, no locking) instead; a
  GitHub fork of a public repository can't be private, so the guides say "use this template"; a control plane image
  without a registry works as an init container that fetches the release and checks its SHA256SUMS onto distroless;
  a Terraform resource that needs an ID that only exists later (a device that hasn't joined yet) gets a `count` on an
  empty default instead of a `REPLACE_ME`; making every secret's 1Password item up front from one list (random values
  where possible, `REPLACE_ME` where the person pastes, a validator that fails when code reads an item the list
  lacks) turns twenty interruptions into one sitting. Leak safety for a public cut: create the repository private,
  gitleaks plus a grep for every private name the source's owner can list (domains, tailnets, hostnames, people,
  vaults, org names, MACs), review, then publish. Written: `docs/guides/server-setup.md`, the example repository's
  `docs/guides/`. Not yet: the end-to-end test on a throwaway rented host.
- **A web dashboard that's only one way in.** People want to look around (machines, sessions, what's waiting on them),
  but a UI with its own back door drifts from what agents and scripts can do. The dashboard reads and acts only
  through the control plane's API with its own token, checks each person against the policy on every page (so access
  taken away ends within a minute), and keeps no state, so it moves like any plugin. Footguns: a read token shows
  approvals but can't decide them (give it an admin token to approve from the dashboard); restarting it signs everyone out. Where it lives:
  `docs/dashboard.md`, `plugins/dashboard/`. To write: a guide that adds it to a running fleet, with the screenshot.
  Written: `docs/dashboard.md`.
- **Alerts in a chat room your agents act on.** Monitors (Alertmanager, Gatus) usually post to a chat room people
  read; agents should hear the alerts for the services they own and answer in the room. Solved with the Matrix plugin:
  a bot reads the room, each message becomes an event on the room's channel (routes give matching ones a subject, so an
  owner subscribes to its own), and a shared tool posts replies, under the access policy. Footguns: the bot needs its
  own account and an invitation, and in an encrypted room a sender's app must share its keys with the bot's device
  (until then the plugin publishes "can't decrypt" instead of the text); a homeserver sends only the latest messages of
  a busy room after a gap (the plugin fetches the rest); matrix-sdk's SQLite store links an older `libsqlite3-sys`
  than sqlx and rusqlite, and Cargo links a native library once per workspace, so the plugin is a workspace of its own
  (`plugins/matrix`, its own lockfile, built with `--manifest-path`). Alertmanager posting straight to a webhook
  endpoint is the other way in: one event per alert, its repeats dropped. Written: `docs/plugins/matrix.md`,
  `docs/guides/monitoring.md`. To write: a guide from an empty Matrix server (Synapse or Conduit) to an agent answering
  its first alert.
- **An agent that was offline missed an event.** Nothing is queued, so a CI result or an alert that came while its
  session was closed or waiting on the person was gone for it. Solved: every event is kept with its delivery results,
  and `fleetlayer events` lists what failed to reach the calling session since it last asked (7 days back), marking
  it read. Written: `skills/fleetlayer/SKILL.md` ("Channels"), `docs/link.md`.
- **Too many agents building at once run a shared server out of memory.** Many agent sessions on several machines
  each start Rust builds and test runs on one build server, and together they exhaust its memory (it happened: the
  host ran out of memory with every session building at once). Per-build limits (a memory scope, fewer jobs) help
  one build but not ten. Solved with leases: one authority on an always-on node hands out counted slots
  (`fleetlayer lease acquire build-server --wait`), first come first served, and every lease ends by itself when its
  session stops or idles, its process exits, or its TTL passes, so a crashed agent never holds a slot for good.
  Footguns: a lease tied to a session is lost when the agent ends its turn with a build still running in the
  background (it goes idle), so long background builds tie the lease to the build's process (`--pid`); a script's
  lease must follow the script's own process, not the helper's (`$(helper acquire)` runs in a subshell that exits at
  once), so on-dev passes its PID; a build that runs in the background on the server (an image build) holds its slot
  through a stand-in process a watcher stops when the build's status file appears. The same primitive carries claims
  the person approves once (a mail filter while an agent watches CI): Fleetlayer keeps the lease, the approval
  (through the access policy) and the expiry, and the service that owns the filter acts on start and end events.
  Written: `docs/plugins/leases.md`, `plugins/leases/skill/SKILL.md`, `scripts/fleetlayer-dev-slot`.
- **A command that only works on one machine, for agents that run elsewhere.** A deploy tool that needs a touch of
  the security key in the laptop, its own review dialog on the desktop and the person's own CLI sign-in can't run in
  an agents VM, and giving agents a shell on the laptop gives them everything. Solved with shared commands: the
  laptop's node declares a few commands in `node.yaml` (`commands:`, the program as an argument list with typed
  `{param}` placeholders: choice, text, pattern, file), agents list them with `fleetlayer commands` and run one with
  `fleetlayer run <name>@<node>`. The laptop checks every argument, the access policy decides `run` on
  `command:<name>@<node>` (each run asks by default, `for: once`, showing the exact argument list), and it runs by
  direct exec with the output streamed back. Footguns met on the way: a text value starting with `-` is read by most
  programs as an option (refused unless `allow_dash`), launchd's `PATH` is short (give the program's full path; the
  node's health fails when a command's program can't be found), and a file parameter must never be a path the agent
  picks (the node writes the bytes to a new 0700 folder of its own). Written: `docs/guides/shared-commands.md`, with
  Rack Gateway as the worked example; the skill section in `skills/fleetlayer/`.
- **Agents run in plain tmux, not a session manager Fleetlayer knew.** Most Claude Code users run it in a terminal,
  tmux or the desktop app, so the fleet saw none of their tmux sessions. Solved with `fleetlayer-tmux`, which reads
  tmux without attaching a client (an attached client counts as the person's, resizes windows and shows in the status
  line). Footguns met on the way: tmux has no event stream that doesn't attach a client, so the plugin polls
  `list-panes` once a second; the agent is rarely the pane's own process (a shell runs it), so it walks the process
  tree, nearest agent first, and stops at herdr or another manager run inside a pane, or the fleet sees one session
  twice; Claude Code's session registry (`~/.claude/sessions/<pid>.json`) carries its state (`busy`, `idle`,
  `waiting` with what for, `shell`), so status needs no screen-scraping for Claude Code; `send-keys` with text that
  ends in `;` is cut at the `;` (tmux's command separator), so text goes in through a buffer of the plugin's own
  (`load-buffer` from stdin, `paste-buffer -d -r -p`), and `-r` matters, or each newline is sent as Enter; keys sent
  while a person scrolls (copy mode) go to copy mode, so nothing is typed then; a login shell started by tmux resets
  PATH from `/etc/profile` before reading the person's own profile, so new agents start through `$SHELL -lc 'exec
  "$0" "$@"'` with their arguments as positional parameters. Written: `docs/plugins/tmux.md`, `plugins/tmux/`.
- **Starting a session on the herdr everyone downloads.** `fleetlayer session start` opened herdr tabs with `herdr tab
  create --agent <harness> --`, which only a fork of herdr has: herdr 0.9.5 from herdr.dev answers `unknown option:
  --agent`, so starting sessions failed for everyone on stock herdr. Solved in the herdr plugin: the first open tries
  `--agent`, and on that answer the plugin remembers (for as long as it runs) to open a plain tab (`herdr tab create
  --no-focus`, and `herdr workspace create` first when herdr has no workspace yet, renaming its numbered first tab),
  then start the agent in it with `herdr agent start <name> --kind <harness> --pane <pane> -- <args>`, closing the tab
  when the start fails. Written: `plugins/herdr/src/herdr.rs`, `docs/requirements.md`.
- **Agents waiting on each other poll, or forget.** An agent waiting for another session to finish (or for a run, an
  alert) either checks back in a loop, spending tokens and API calls, or says "I'll check later" and never does; a
  deck that shows the fleet live read the whole fleet every few seconds. Solved with the `session.status` channel
  (an event per status change, with what started each turn: a person, a message, a scheduler entry or nothing seen),
  watches (`fleetlayer watch --session <tab>@<node>`: one message when it stops working, or at a deadline), and a
  cursor feed for services (`GET /v1/events?after=&wait=`). Footguns met: the harness's prompt hook arrives a moment
  after the session manager says "working", so status events wait three seconds for it; a message typed into a
  terminal by a messaging tool looks to Claude Code like the person typing, so the node's own record of what it
  delivered wins for ten seconds; a flapping session must not flood subscribers, so events are capped per session,
  with the last change held, never dropped. Written: `docs/events.md`, the fleetlayer skill's Watches section.
- **Agents spend tokens on work nobody reads.** An overseer that audits every 30 minutes, a deck that refreshes in the
  background, a mail agent that triages at 3 am: all of it is wasted while the person is out or asleep, and agents
  can't tell. Solved with the presence plugin: one authority per fleet combines the laptop's screen lock and idle time
  (macOS `ioreg`: `HIDIdleTime` of `IOHIDSystem`, and `CGSSessionScreenIsLocked` in the registry root's
  `IOConsoleUsers`, both readable with no privacy permission), looks at pages on the phone, what the person told any
  session, planned absences and their night, into present, semi_present, away or asleep. Two footguns it handles: a
  person who says "going to lunch" is still typing, so a stated away holds until the desk has shown them gone; and a
  laptop that sleeps stops reporting rather than reporting "away", so a desk report goes stale after 3 minutes and
  never leaves someone present. Written: `docs/plugins/presence.md`, the `fleetlayer-presence` skill. Home Assistant
  (home or out) is planned as another source.
- **Running pi, OpenCode, Gemini CLI or Cursor beside Claude Code, and what each harness can do.** People asked which
  harnesses Fleetlayer covers. Solved with `fleetlayer-harness` (one binary, one plugin per harness) and the node
  learning each harness's start, resume and model flags. Footguns met on the way: herdr reports a pi session by its
  file (`agent_session.kind: "path"`), not its ID, so the herdr plugin takes the ID from the file name or every pi
  session would be listed under a path that `pi --session` can't resume; herdr doesn't recognise Gemini CLI's process
  on every system (it runs as `node`), so the pane isn't listed at all, and herdr keeps a session ID reported for a
  pane only from an integration it knows: the Gemini hook reports the pane's state to herdr (`pane report-agent`, which
  makes herdr list it unnamed; only when herdr showed no agent at the session's start, since a report takes over
  herdr's own detection, and herdr still refuses `agent prompt` there because Gemini CLI works in a second `node`
  process that isn't the pane's foreground process) and passes on `HERDR_PANE_ID`, and the node joins a harness's session to the session
  manager's unnamed `@<pane>` entry by its address (`take_names` in `crates/fleetlayer-node/src/sessions.rs`);
  OpenCode 1's plugin `serverUrl` is in-process, not a port anything else can reach, so the message goes through the
  plugin's own `client.session.promptAsync`; OpenCode keeps sessions in SQLite, read through `opencode export`; pi
  needs `deliverAs: "steer"` to take a message while it works; Gemini CLI's hooks are on by default and its settings
  may hold comments (such a file is left alone and reported); Gemini CLI refuses to run in a folder it doesn't trust
  (`trustedFolders.json`), and Cursor checks for `~/.cursor/projects/<slug>/.workspace-trusted`; ACP reaches only the
  sessions the ACP client starts, never a person's terminal session, so it's for headless sessions only. Where it
  lives: `docs/harnesses.md`, `docs/plugins/{pi,codex,opencode,gemini,cursor}.md`, `plugins/harness/`. Still to write: a guide per harness
  (installing it, signing in, the node.yaml entry, what to expect).
  Written: `docs/harnesses.md`.
- **Testing an agent harness without an account.** pi and OpenCode take an OpenAI-compatible provider in their config
  (`~/.pi/agent/models.json`, `provider` in `opencode.json`), and Gemini CLI follows `GOOGLE_GEMINI_BASE_URL` with
  `GEMINI_API_KEY` and `security.auth.selectedType: gemini-api-key`, so a 100-line fake model server (answers "pong:
  <text>", asks for a shell command on `RUN: <cmd>`, waits on `SLOW`) drives all three through real turns, tool calls
  and permission prompts. Run them under a Unix user of their own on the build server, never with the real HOME (see
  the sandboxed-HOME entry above). Cursor has no such switch: it needs a signed-in account. Where it lives:
  `plugins/harness/e2e/fake-model.py`. Still to write: a script that runs the whole check in CI.
  Written: `docs/guides/harness-integration.md`.
- **A compile cache that restores a workspace crate from before a version bump.** On a shared build server with
  kache as `RUSTC_WRAPPER`, a version bump plus a rebase left a checkout failing with E0460 ("found possibly newer
  version of crate fleetlayer_protocol") and E0463; deleting the checkout's copy fixed it. Cargo can't keep a wrapper
  off workspace members (`RUSTC_WORKSPACE_WRAPPER` only adds one), so `scripts/on-dev` now recovers by itself: on
  E0460/E0463 naming a workspace crate it cleans only the workspace's own crates (dependencies stay cached) and runs
  the command once more. Written: `scripts/on-dev`. For the guide on build servers and compile caches.
- **A compile cache can fail a build without saying why.** Now and then rustc run through kache exits 1 with no
  diagnostic at all (cargo prints only "process didn't exit successfully: `kache rustc …` (exit status: 1)"), and the
  same command passes when run again. `scripts/on-dev` now spots that shape (kache in the failing command, no
  `error:` or `warning:` line besides cargo's own summary), runs the command once more without `RUSTC_WRAPPER`, and
  logs each case to `~/.local/state/fleetlayer/on-dev-kache-failures.log` so a pattern shows. To report it upstream,
  rerun with `KACHE_LOG=debug` and leave `target/` alone. Written: `scripts/on-dev` (sc-9924). For the same guide.
- **macOS asks "would like to access data from other apps" at every browser connection.** Playwright MCP's extension
  mode opens its connect page by starting Chrome's binary; started by a background service (the node, the cookies
  plugin), that Chrome counts as the service's, and macOS's privacy checks ask the person each time. Solved: Fleetlayer
  writes a Chrome opener (`~/.local/state/fleetlayer/open-chrome`, `open -g -b com.google.Chrome <address>`) and uses it
  as `PLAYWRIGHT_MCP_EXECUTABLE_PATH`, the cookies plugin's default on macOS. The page opens in Chrome's last-used
  profile. Written: `docs/guides/browser.md`, `docs/plugins/cookies.md`, `crates/fleetlayer-protocol/src/local.rs`.
- **Agents take turns on one staging environment.** With several agents finishing branches the same afternoon, each
  wants staging, and two branches deployed over each other test neither. A deploy queue gives one branch the
  environment at a time and frees it when the agent's session dies. Its phases come from CI's per-job commit statuses,
  except the approval holds, which report success before anyone approves and must be ignored. Its page only showed
  styles in dark mode for weeks: an unclosed `@media` block swallowed every rule in light mode, and nobody looked in
  light mode. Solved: Deploy Queue (github.com/fleetlayer/deploy-queue), with a test that the CSS braces balance.
  Written: `docs/built-on-fleetlayer.md`, `docs/guides/deploying-with-agents.md`.
- **Two sessions apply Terraform over each other.** A lock per component (one holder per `racks/us`, others free) is a
  lease whose slots count per payload field: `per: component` (leases plugin). A change that touches several takes one
  lease each in sorted order, so two sessions never deadlock. Written: `docs/plugins/leases.md`, the leases skill.
- **herdr's readiness wait, its event subscription and stock herdr.** On a Mac, `herdr tab create --agent` timed out
  for pi, OpenCode, Cursor and Gemini CLI with each one's ready prompt on screen, while `herdr pane list` showed the
  agent idle, so every `fleetlayer session start --harness …` for them failed and closed the tab. The herdr plugin now
  asks herdr's own view of the pane after such a timeout and accepts only the same agent waiting for input; non-Claude
  harnesses get 30 seconds instead of 110. Stock herdr 0.9.5 refuses an `events.subscribe` that names
  `pane.agent_status_changed` without a pane, or `pane.agent_exited` at all, and the whole request fails: the plugin
  falls back to the types stock herdr knows (status from `pane.updated`, ends from `pane.closed`/`pane.exited`). A
  closed tab's event names its agents' sessions only when they have IDs, so an unnamed session (`@<pane>`) stayed
  listed as idle until the plugin ended it too. Where it lives: `plugins/herdr/src/herdr.rs`. Still to write: the
  herdr guide's note on versions (stock vs a build with `tab create --agent`).
  Written: `docs/guides/harness-integration.md`.
- **Claude Code's grey prompt suggestions look like typed text to a screen reader.** An idle Claude Code session often
  shows a suggestion on its empty prompt line (`❯ ` then, say, `add the rule to the docs` in grey). Read as plain text
  (`herdr agent read`, `tmux capture-pane -p`), the line looks typed, so anything that checks "is the input line
  empty?" before typing into a session (Fleetlayer's say and session commands, from the dashboard's Work tab too)
  refused every idle session with a suggestion as "someone is typing". The suggestion is drawn dim (SGR 2), so the
  node now asks the session manager for the screen with its styles (`ansi: true` on the screen method: herdr's
  `--format ansi`, tmux's `capture-pane -e`) and leaves dim text out of the input box, before typing and on the re-read
  just before Enter (the suggestion can still be drawn there until the first key lands). Where it lives:
  `crates/fleetlayer-node/src/act.rs` (`input_line`), `docs/protocol.md`. Still to write: a note in the guide on
  driving sessions from scripts, for anyone reading Claude Code's screen themselves.
  Written: `docs/guides/driving-claude-code.md`.
- **Machines run out of room by surprise.** A build swaps a VM solid, a disk fills, the laptop sits idle while agents
  queue for one build server, and agents end up watching caps and tuning memory by hand. Memory "used" misleads (page
  cache); pressure stall information (`/proc/pressure/*`) and macOS's memory pressure level are what predict a freeze,
  and inside an LXC or Docker container `/proc/meminfo` shows the host's memory unless lxcfs is there, so the
  container's own cgroup limit (`/sys/fs/cgroup/memory.max` at the namespace root) has to be read instead. Solved: the
  capacity plugin and the dashboard's Capacity tab. Written: `docs/plugins/capacity.md`, `docs/dashboard.md`. Still to
  write: a capacity planning guide (one node per machine runs it, what each state means, what to do when a machine is
  strained), once leases admit work by headroom.
- **Stopping a command that waits for a lease leaves the wait in the queue.** Killing `scripts/on-dev` while it waits
  for a build slot (Ctrl-C, or an agent's tool stopping it) left its lease waiting, holding a place in line that nobody
  would use until its TTL. Solved by hand: `fleetlayer lease release <id>`. Where it lives: the leases plugin (a wait
  whose holder's process is gone should end, as a held lease does) and `scripts/on-dev`.
  Written: `docs/plugins/leases.md`.
- **Putting agents in Slack without a public URL or a hosted app.** Teams want the Shopify River shape (mention the
  bot, an agent answers in the thread), but a hosted Slack app has to be on the Marketplace to get usable rate limits,
  and Marketplace apps can't use Socket Mode, so the vendor would receive every message in plaintext. Solved with the
  customer's own internal app made from a shipped manifest (`fleetlayer-slack manifest` prints the pre-filled
  `api.slack.com/apps?new_app=1&manifest_json=…` link) and Socket Mode on their node. Footguns met on the way: the
  manifest can't create the app-level token (`xapp-`, scope `connections:write`), so that's a manual step after
  creating the app; a bot's `display_name` takes only lowercase letters, digits and `- _ .`; `agent_view` is a one-way
  switch and partly needs a paid plan, so the manifest stays a plain bot; Socket Mode keeps nothing for a bot that's
  away, so the plugin reads each channel's history back after a gap, and acknowledges an envelope only after saving
  it; slack-morphism's Socket Mode listener has no disconnect hook, so a health check couldn't see a dead connection,
  and the plugin runs its own small loop (pings every 30 s, a new connection after 90 s of silence). Written:
  `docs/plugins/slack.md`, `plugins/slack/skill/SKILL.md`. Still to write: the hosted path (a Marketplace app whose
  HTTP ingress seals bodies to the customer's node), and Slack's AI-app surfaces once the plugin uses them.
- **An agent driving a browser reads a token off the page by accident.** Adding scopes to a Slack app in the person's
  Chrome, the agent searched the OAuth page with a broad pattern, and the result carried the Bot User OAuth Token's
  value, since the accessibility tree holds the field's text. Fixed by revoking the app's tokens (Revoke All OAuth
  Tokens), reinstalling, and the person pasting the new token into 1Password; the old one answered `account_inactive`
  within seconds. Revoking also took the bot out of its channel (the node went red: "the bot isn't in #… (not a
  member)") until it was invited again. Rule now in `skills/fleetlayer-browser/SKILL.md`: on a page that shows a secret, find elements by an
  exact label, never snapshot it, and rotate anything that leaks. A browser tool that redacts token-shaped text from
  snapshots would make it structural.
- **An agent answering in a team channel doesn't know who reads the answer.** Connecting a person's own agent to a
  channel their colleagues read means its answers reach the colleagues too, while the agent has the person's private
  notes and the company's finances within reach. A rule only in the skill is easy to miss in the moment. Solved: the
  Slack plugin's `note:` per conversation, a line from the config (so the agent can trust it) in every message from
  there, right after who wrote it ("Everyone at Acme reads this channel: nothing private"), and the skill says that
  everyone in a channel reads the answer. Setting it up end to end took one Socket Mode check
  (`fleetlayer-slack check`), a DM and a mention from the person's account, and the agent's replies in each thread a
  few seconds later. Lives in `docs/plugins/slack.md` (Settings) and `plugins/slack/skill/SKILL.md`.
- **`fleetlayer-dashboard demo` times out on a machine that also runs sign-in.** The demo listens on 127.0.0.1:7690,
  and one setup ran the sign-in service on that same port behind a firewall rule that drops every connection to it
  except from the proxy (`tcp dport 7690 drop`, which matches loopback too). The demo starts and says it's listening,
  but every request times out. Solved for now with `fleetlayer-dashboard demo --listen 127.0.0.1:<other port>`.
  Written: `docs/dashboard.md` ("Try it": `--listen` and `--frozen`). Still to write: in the firewall guide, exempt
  loopback (`iif lo accept`) or scope the rule to the address the service listens on.
- **A person's Capacity page is empty, or shows fewer machines than exist.** The dashboard shows each person only
  readings from nodes the access policy lets them `read`, and people read only what they own (`default_people: own`).
  Nodes enrolled before owners were recorded have none. Solved: the page says "N machines hidden: you can't read their
  nodes"; give the nodes an owner (`fleetlayer-control node owner <name> <person>`) or share them with a `read` rule.
  Written: `docs/dashboard.md` ("Who sees what"). Still to write: the guide for a team, where who owns which machine
  decides who sees its figures and its spend.
- **Asking an agent for a change on the page it made, without leaving the page.** Copying a sentence from a report
  into a terminal and saying where it was is slow, and a message from a web service in its own name is outside data,
  so it could never approve the change. Solved: a page's chat sends the person's words through say with a delegate
  token, as them, and the pages service builds the quote's place from the file on disk (blocks carry their byte range,
  `data-src`, so a selection is found again across Markdown marks). Footguns met on the way: say types only into an
  idle session at an empty prompt, so messages have to wait for idle; an app on a sibling subdomain is the same "site"
  to the browser, so SameSite=Strict cookies don't stop it posting, and chat requests need a token and an exact
  Origin; a page's frontmatter could name any session, so the service believes it only if that session may write the
  page; a plugin's access check could ask only about things a tenant owns, so a look-only `attach` question about a
  session was added. Written: `docs/plugins/pages.md` ("Chat"), `plugins/pages/skill/SKILL.md`. Still to write: a
  short guide section on turning chat on for an existing pages service (the delegate token, the grant, `control:`).

- **Reading what a person said from Claude Code's transcript: the messages sent mid-turn aren't `user` records.**
  A message typed while Claude Code is working (and a message from another session, or a background task's notice,
  that arrives then) is written as an `attachment` record of type `queued_command`, with the text in `prompt`, its
  own `origin` and `timestamp`. A reader that only looks at `user` records misses most of what a person says in a
  long working session (in one real session, 9 of 17 messages). Pasted text arrives wrapped in `<pasted_content>`
  markers. Solved for the timeline: `crates/fleetlayer-timeline` reads them (`what_arrives_while_the_agent_works_is_shown_too`).
  Still to do: the summaries plugin's own parser reads only `user` records.
  Written: `docs/guides/driving-claude-code.md`.
- **Agents in your own browser keep taking the tab you're typing in.** Playwright MCP's extension mode activates
  every tab it opens and focuses Chrome's window at each connection. Its `--background` switch (0.0.86, extension
  0.5.0, Chrome 158 for the connect page) stops that, and then agents stop working: Chrome gives a hidden tab no
  animation frames and drops its input, so `browser_click` times out on the "stable" check and typed keys vanish
  without an error; and in background mode Playwright's relay answers `Page.bringToFront` itself, so no tab can be
  shown on purpose. Solved without a fork: Fleetlayer's Chrome opener starts a bridge between Playwright's relay and
  the extension (`fleetlayer-node browser-bridge`), which sends `Emulation.setFocusEmulationEnabled` for each tab the
  session attaches and `Page.bringToFront` when the node's `browser_focus` tool asks. The node learns which tab is
  the session's current one by having Playwright evaluate a marker string there and watching which tab the
  evaluation goes to. Other footguns: the opener must pass Chrome's `--open-in-background` on, and on macOS the way to
  pass arguments to a running Chrome without the "data from other apps" prompt is `open -n … --args` (checked with
  the signed node under launchd, Chrome 158, macOS 27: macOS counts the short-lived second Chrome as Chrome and asks
  nothing); a test Chrome for Testing started without `--use-mock-keychain` raises a keychain prompt that takes the
  person's focus. `Page.bringToFront` makes the tab the one showing and its window the browser's front window, but
  macOS leaves the browser behind the app in use, which is what most people want; the tool's `window: true` adds
  `open -b com.google.Chrome` to bring the app forward. A switch of the tab alone, leaving the browser's windows in
  their order, isn't possible through the extension as it is. With the screen locked, background tabs kept rendering
  and taking clicks in the person's Chrome, while a test browser whose window was fully covered rendered nothing; and
  nothing comes in front of the lock screen. A guard on message ids the node uses itself must name them exactly:
  `fleetlayer mcp` reconnects with an id of its own (`fleetlayer-reinit`), and a guard on the whole `fleetlayer-`
  prefix stopped every session reconnecting. Written:
  `docs/guides/browser.md`, `skills/fleetlayer-browser/SKILL.md`, `crates/fleetlayer-node/src/browser_bridge.rs`.
  Linux desktop path, tested (sc-8236, Chrome 132 under Xvfb, with the bridge's CDP calls): background tabs render
  (rAF runs), take clicks and typed text and screenshot while the person's tab stays visible, and `Page.bringToFront`
  shows one; but Chrome on Linux ignores `--open-in-background` on the handoff to a running Chrome, so the connect page
  becomes the active tab, once per connection. Still to test: `window: true` on an unlocked Mac with the person's own
  Chrome (seen working with a test Chrome).
- **Typing several lines into an agent's terminal without submitting them.** In a terminal, a newline in typed text
  is Enter, so a message of several lines sent as plain text submits its first line and leaves the rest to arrive on
  their own (and a later line starting with `/` would run as a command). The fix is a bracketed paste: the text goes
  between the terminal's paste markers (`ESC[200~` and `ESC[201~`), the program keeps its newlines in the input box,
  and one Enter afterwards submits it. tmux does it with `paste-buffer -p -r` (it adds the markers only when the
  program asked for them). `herdr pane send-text` writes its text as it is (herdr 0.9.5: escape sequences pass
  through, and it adds no markers), so the plugin adds the markers itself; herdr's own `agent prompt` pastes and
  presses Enter in one go, which leaves no moment to read the box back first. Claude Code shows a paste of up to a
  few lines in full and a longer one as `[Pasted text #1 +12 lines]`, so a read-back has to accept that placeholder,
  and one backspace takes the whole placeholder out. The text must hold no control characters, or it could end the
  paste itself. A paste's newlines are only safe in a program that takes bracketed pastes: anywhere else each one is
  Enter, before any read-back can stop it. So the first line is typed alone (it can't submit anything) and has to
  read back in the agent's input box before the rest is pasted: a drawing of an input box left on screen above a
  shell fails that check. The placeholder counts the paste's newlines (`+4 lines` for four), which the read-back
  checks. Written: `fleetlayer_protocol::link::sayable`, `plugins/herdr/src/herdr.rs`,
  `plugins/tmux/src/tmux.rs`, `crates/fleetlayer-node/src/act.rs`. Not tested: programs that don't ask for
  bracketed pastes, where the lines arrive as plain text.
  A busy Claude Code turns typed text into a paste too: when the session is slow to read its input, a long typed line
  arrives in one read, and Claude Code takes anything around 800 characters or more arriving at once as a paste, so
  the box shows `[Pasted text #4]` (no line count) instead of the line. A check that waits for the first line letter
  for letter then never pastes the rest, and the message sits half-typed in the box (6 Dec 2026: every message whose
  first paragraph was long, sent from a phone to a long-running session, stuck this way; an idle session shows the
  same line typed out). So a long first line's read-back also accepts a bare pill (the box was empty a moment before),
  and the full message can read as two pills, `[Pasted text #4][Pasted text #5 +3 lines]`, or the first's pill
  followed by the rest in full; each pill is one backspace.
- **Building the iOS app.** The app (`apps/mobile/ios`) is SwiftUI over the core package, and its Xcode project is
  generated, not kept in git: `xcodegen generate` in that folder writes `Fleetlayer.xcodeproj` from `project.yml`,
  so two sessions never fight over a project file. A simulator build is
  `xcodebuild -project Fleetlayer.xcodeproj -scheme Fleetlayer -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' -derivedDataPath build build`.
  It needs a Mac, so it's the one build that can't go to the Linux build server: on a laptop shared with other
  sessions, take a lease on it first and release it after. The core package holds everything that can be tested
  without Apple's UI, and its tests run on Linux. The app locks itself with Face ID, Touch ID or the phone's
  passcode whenever it leaves the foreground; a phone with no passcode stays open. Written: `apps/mobile/ios`. Not
  tested: anything past the first launch (no fleet was connected), a real phone, and a build in CI.
- **A phone app that asks for one address.** The app signs in at the sign-in service but talks to the control
  plane, which are two addresses. The control plane now tells apps where its sign-in service is
  (`/.well-known/fleetlayer`, from `signin:` in `control.yaml`), so the person types only the fleet's address;
  the setting is read at start, so the control plane restarts to take it. To sign a phone in, three things have to
  be in place: that setting, a `device: true` client in the sign-in service named as the app names itself (the iOS
  app: `mobile`, returning to `ai.fleetlayer.mobile:/signin`), and a policy rule letting the person `sign_in` on
  `service:mobile`. iOS gives an app the phone's generic name (`iPhone`) unless Apple grants an entitlement, so
  that's the device's label. Written: `crates/fleetlayer-control/src/api.rs` (`well_known`),
  `apps/mobile/ios/Fleetlayer/SignIn.swift`, `docs/plugins/signin.md`. Not tested: a sign-in from the app against a
  real sign-in service.
- **Icons that hold up on every surface: opaque, full-bleed, and drawn for 16 px.** An app icon or favicon with a
  transparent background floats as a bare glyph in a browser tab or on a home screen, and the App Store rejects an
  iOS icon with an alpha channel at all, even a fully opaque one. So every icon file is a full square with its
  background painted in, and PNGs are written without alpha (flatten them; check the channel count, not only the
  pixels). iOS rounds its own corners, so the 1024 px icon and the 180 px apple-touch-icon are plain squares. Draw
  the 16 px favicon on its own grid rather than shrinking the big icon: whole-pixel cells and gaps, the same margin on
  every side (an off-by-one in the grid shows at 16 px), and check it at 1:1 in a light and a dark tab. With an
  Xcode project generated by XcodeGen, the asset catalog inside the sources folder is picked up, but the target also
  needs `ASSETCATALOG_COMPILER_APPICON_NAME: AppIcon`. A site header can use a rounded version of the tile, since it
  sits on the page's own background. Written: `site/public/` (the favicon set), `site/src/assets/mark.svg`,
  `apps/mobile/ios/Fleetlayer/Assets.xcassets`. Not tested: an App Store upload.
- **A password manager makes Chrome drop an automated tab.** An agent driving the person's own Chrome through a
  debugger extension (Playwright MCP's, or any `chrome.debugger` client) loses its tab a moment after it types into a
  name, email or address field: Chrome detaches the debugger from any tab another extension puts a frame in, and
  1Password's inline menu is such a frame. Playwright reports "Target page, context or browser has been closed" (or
  "No open pages available"), the tab stays open in the person's window, and nothing in the logs says why. Found by
  logging DOM additions to the page's localStorage and reading them from a second tab: `COM-1PASSWORD-MENU` was added,
  and focus emulation ended in the same instant. Fields with `data-1p-ignore` get no menu and the tab survives, as long
  as the attribute is there before the field is focused. Solved in the browser bridge, which has Chrome mark every
  field of an agent's tab from an isolated world (`Page.addScriptToEvaluateOnNewDocument`), and the node, which
  explains the error to the agent and counts it. Written: `docs/guides/browser.md`, `skills/fleetlayer-browser`,
  `crates/fleetlayer-node/src/browser_bridge.rs`. Two traps when explaining the error to an agent: Playwright's words
  alone also come when the person cancelled Chrome's debugging bar (`canceled_by_user`: telling the agent to reopen
  would go against them), when a tab was closed, and when a page's script throws them; so the bridge notes each
  detach with its reason and each closed tab, and the node explains only what those notes show. Not covered: fields
  in another site's frame or a closed shadow root, a password manager's save-login and passkey frames, and extensions
  other than password managers.
  A MutationObserver isn't soon enough (6 Dec 2026, sc-10201): a page that adds a field and focuses it in the same task
  (React's autofocus; Apple's new-key page) focuses it before the observer's callback runs, so 1Password's focus
  listener saw an unmarked field and the tab went on every load, though the field was marked a moment later. Found by
  moving to the page inside its own app with `focus()` switched off: every field marked, no menu. Now the script also
  marks a field from a capturing `focus`/`focusin` listener on `window`, added at document start, which runs before an
  extension's listener; and it walks and observes open shadow roots. And an "opt in for this sign-in" that holds for
  the tab must end on the agent's own navigation too, not only on its next click or key.
  Then the trap the other way (2 Dec 2026): the marks hide the menu from the person too, so they couldn't fill a
  sign-in in a tab an agent opened for them. Now the script takes them off on the person's own click or key press
  and the bridge puts them back just before the agent's input. The page can't tell the two apart (input sent through
  the debugger is trusted too), so the bridge tells the script "the agent, for the next 3 seconds" before each of the
  agent's clicks, keys and Playwright fills, and the script reports the person through a binding that exists only in
  its isolated world (`Runtime.addBinding` with `executionContextName`). Snapshots must not count as the agent: one
  follows nearly every action, and would take the menu away the moment it appeared. And since the person's menu
  still detaches the tab, the bridge hides that detach from Playwright and attaches the tab again itself once Chrome
  allows it (it refuses while the frame is there), sending Playwright's setup commands again (domains, bindings,
  init scripts with their identifiers mapped, auto-attach, emulation): Playwright's extension relay keeps the page as
  long as it never hears `chrome.debugger.onDetach`. Two traps: the extension also reports `target_closed` when the
  person drags a tab out of the session's group (re-attaching then fails with "not owned by this client", which
  ends the attempt), and a Chrome setting to keep the debugger through another extension's frame doesn't exist.
  And a third (5 Dec 2026): the marks are on form fields only, so a page's "copy token" button can still bring up a
  password manager's frame (most likely its offer to save what was copied) in a tab the person never looks at. The
  bridge waited ten minutes for it to close, as it does for a person filling a sign-in, and the agent's every call
  answered "busy". Now a tab nobody is at (no click or key press of the person's since the agent's last, no
  `browser_focus` with `password_manager: true`) is given up after a minute, and the busy answer says to open a new
  tab if it lasts. Written in the same places.

## Stopping an agent and its queued messages from a phone: Claude Code's keys and its transcript

- **What:** people stop agents with Esc and type ahead while they work all day; from a phone or a page they need the
  same: a Stop button, their messages queued like typed-ahead ones, and "send now".
- **How it was solved:** (found on Claude Code 2.1.332, 30 Nov 2026) Esc while it works stops the turn, and a message
  it had queued is read at once. A message typed while it works is queued, drawn above the spinner as `❯ <text>` with
  `⎿ Queued · ctrl+enter to send now`, and the empty box then shows a dim `Press up to edit queued messages` (SGR 2,
  so a plain-text read of the screen takes it for typing). Its keybindings bind `chat:sendNow` to `ctrl+enter` and
  to `ctrl+x ctrl+s`: the second is plain control bytes, so it reaches Claude Code through any terminal, herdr
  (`herdr agent send-keys <pane> ctrl+x ctrl+s`) and tmux, where `ctrl+enter` often doesn't. `ctrl+x enter` is
  `chat:queueSubmit`. The queue is in the transcript: `queue-operation` lines, `enqueue` with `content` (the text)
  for what the person typed, `enqueue` without content for Claude Code's own items (task notifications, other
  sessions' messages, often wrapped in a tag), `dequeue` when a turn starts with the oldest, and `remove` with the
  text and a reason (`absorbed_mid_turn` when Claude takes it in at the next tool result). Replaying them gives the
  queue; a new process doesn't take over the old one's. A footgun when testing: Claude Code refuses a foreground
  `sleep 90`, so make a long step some other way (`python3 -c "import time; time.sleep(100)"`). Other harnesses
  differ (Codex: Enter steers after the next tool call, Tab queues, Esc with a steer pending sends it; OpenCode
  takes Esc twice; Gemini CLI says `esc to cancel`): `docs/harnesses.md` has the table.
- **Where it lives:** `crates/fleetlayer-node/src/act.rs` (interrupt and send now, with their screen checks),
  `plugins/claude-code/src/queue.rs` (the queue from the transcript), `docs/protocol.md` ("Stop and send now",
  "Queued messages"), `docs/harnesses.md`. The guide to write: using Stop, queued messages and Send now from the
  phone and pages, and what each harness supports.
  Written: `docs/guides/driving-claude-code.md`.
- **Prompts dismissed with Esc** (found 1 Dec 2026, Claude Code 2.1.332): no hook reports the dismissal; the
  transcript gets a `tool_result` for the prompt's call ("The user doesn't want to proceed with this tool use",
  `is_error`). `PreToolUse` carries `tool_use_id`, `PermissionRequest` doesn't (its keys: `session_id`,
  `transcript_path`, `tool_name`, `tool_input`, `permission_suggestions`, `prompt_id`...). Fleetlayer installs no
  PermissionRequest hook any more (it switches bypass off), so a permission prompt comes from the `permission_prompt`
  notification and is tied to the one unfinished `PreToolUse` call of its tool; the matching by tool and input against
  the transcript went with the hook (sc-9268). A subagent's tool calls fire
  the session's hooks with `agent_id` and `agent_type` added, and the call and result are in
  `<session>/subagents/agent-<agent_id>.jsonl`. To get a real permission prompt in a session that bypasses
  permissions, an `ask` rule in the folder's `.claude/settings.local.json` (`"permissions": {"ask": ["Bash(touch:*)"]}`)
  still asks. Lives in `plugins/claude-code/src/hooks.rs` and `queue.rs`.
  Written: `docs/guides/driving-claude-code.md`.
- **Editing one queued message** (found 1 Dec 2026): Up with messages queued puts all of them back in the input box,
  one line each, and writes a `popAll` line per message (with its text); nothing takes out just one. Claude Code's own
  queued items might be taken too (not seen yet), so don't try while any wait. The messages stay in the box when the
  turn ends (they aren't sent), and Up on an empty queue brings back history instead (Down puts the box back), which
  can be the very same text: the screen can't tell the two apart, only the `popAll` lines can. So taking one out means:
  only when the box shows the dim hint, Up, wait for a `popAll` run after the press, check the box holds exactly those
  texts, backspace them out, type the others back in with Enter each, and hand back anything that can't go back.
  Only safe when every queued message is the same person's (re-typing someone else's would put it under the editor's
  name). Lives in `crates/fleetlayer-node/src/act.rs` (`unqueue`) and `docs/protocol.md` ("Editing a queued message").
  Written: `docs/guides/driving-claude-code.md`.

- **Testing an iOS chat screen without a phone in hand.** An agent can compile and install an app but can't see or
  touch the device, so every behaviour bug (text left in the input after send, a scroll that stops short, a tab bar
  that comes back late) waited for the person to hit it. Solved with a made-up fleet served inside debug builds by a
  `URLProtocol` (launch argument `-demo`: no control plane, no sign-in, saved state cleared) and XCUITest tests that
  drive the conversation in the simulator. Lives in `apps/mobile/ios/Fleetlayer/Demo.swift` and
  `apps/mobile/ios/UITests/`; run with `xcodebuild … -destination "id=<simulator>" test`.
  Written: `docs/guides/phone-app.md`.

- **A message box in SwiftUI that grows, then scrolls, without its text leaving the box.** A `UITextView` in a
  `UIViewRepresentable` spilled its words out of its grey box three ways: `sizeThatFits` answered nil for some
  proposals (SwiftUI then used the view's one-line size), a text view made taller than the box to take taps under it
  drew lines outside it, and after an autocorrection and two returns the cursor's line sat half below the edge. Solved
  by always answering `sizeThatFits` (the offered width, or a very wide one when asked how wide it could be), wrapping
  the text view in a plain `UIView` whose extra strip takes the taps and makes the text view first responder, turning
  scrolling on only past six lines, and correcting `contentOffset` after each change and selection change. SwiftUI
  gestures placed outside the representable never fired. Lives in `apps/mobile/ios/Fleetlayer/MessageField.swift`.
  Written: `docs/guides/phone-app.md`.

- **A search box on a list under a large title.** The system's `.searchable` on a `List` with a large title left a
  wide gap under the box, and leaving the search slid the heading down the screen and snapped it back. Solved with the
  screen's own box in a `safeAreaInset(edge: .top)` and the navigation bar hidden, which also lets the row of counts
  hide while the box is focused. Lives in `apps/mobile/ios/Fleetlayer/SessionsView.swift`.
  Written: `docs/guides/phone-app.md`.

- **An icon library in an iOS app as a font.** 1,500 icons as images would be thousands of asset files; an icon font
  (Phosphor's filled weight, MIT) is one 450 KB file plus a JSON list of names, code points and search words made from
  the library's own metadata. Register the font once with `CTFontManagerRegisterFontsForURL`, draw an icon as a
  `Text` of its code point, and keep only the icon's name on the server so another client can draw it its own way. A
  lazy grid inside a form row kept its old height when the results changed, leaving a gap: plain rows of fixed-height
  cells don't. Lives in `apps/mobile/ios/Fleetlayer/IconSet.swift`, `Icons.swift` and `NOTICE`.
  Written: `docs/guides/phone-app.md`.

- **A website's icon from its address.** Asking for `/favicon.ico` gets a 16-pixel icon or nothing. Solved by reading
  the front page's `<link rel="…icon…">` tags, preferring PNG, then the home-screen icon, then the largest `sizes`,
  and only then the usual paths (`/apple-touch-icon.png`, `/favicon.png`, `/favicon.ico`); HTTPS only, a size limit,
  and nothing the image decoder can't read (no SVG). Lives in `apps/mobile/ios/Fleetlayer/IconPictures.swift`.
  Written: `docs/guides/phone-app.md`.

- **Answering Claude Code's question form from another device.** Before pressing keys, the node checks the form is
  still on the session's screen. Claude Code wraps a question longer than the terminal's width over several lines,
  each after a `│` rule, so looking for the question as one string refused every long question as gone. Solved by
  comparing without white space and the rule, and only inside the form: a numbered menu with the cursor, and the
  question between the rule that opens the form and that menu, so the same question quoted in the conversation above
  doesn't count. Checked against screens read from live forms (one choice, several choices, options with previews),
  kept as fixtures. Lives in `crates/fleetlayer-node/src/act.rs` (`showing`) and `crates/fleetlayer-node/src/fixtures/`.
  Written: `docs/guides/driving-claude-code.md`.

- **Matching a message sent with pictures to the session's own copy.** The node types the words, then a line naming
  the pictures (`Picture:[Image #12]`), so a client that pairs what it sent with the transcript by
  text sees two messages. Solved by leaving that last line out of a message's words, for pairing and for display, and
  showing the client's own copy of the pictures over it. Lives in `apps/mobile/core/Sources/FleetlayerCore/Conversation.swift`
  (`spoken`).
  Written: `docs/guides/driving-claude-code.md`.
- **A website whose only icon is an SVG.** New sites built from a starter template often link one `favicon.svg` and
  nothing else, and iOS can't read an SVG as a picture. Solved by drawing it in a web view that's in the window but
  under everything (it draws nothing otherwise), as an `<img>` with scripts off so nothing in the drawing runs or
  fetches, then taking a snapshot. The scroll view's `contentInsetAdjustmentBehavior` must be `.never`, or the page is
  pushed down by the status bar and the drawing's foot is cut off. Lives in `apps/mobile/ios/Fleetlayer/IconPictures.swift`
  (`SVGPicture`).
  Written: `docs/guides/phone-app.md`.
- **Context menus on several things inside one SwiftUI list row.** In a `List` or `Form` row, a long press on any of
  them opens the row's first context menu, so "Remove" on the third picture removed the first. Solved with a long-press
  gesture on each item and a confirmation dialog in place of the menus. Lives in `apps/mobile/ios/Fleetlayer/Icons.swift`
  (`RemovesPicture`).
  Written: `docs/guides/phone-app.md`.
- **One set of layout measures for an app's screens.** Each new screen placed its title and sized its rows by its own
  numbers, so titles sat at different heights and two lists had different row heights. Solved with one file of rules
  and measures that every tab's title and every list row reads. Lives in `apps/mobile/ios/Fleetlayer/Design.swift`.
  Written: `docs/guides/phone-app.md`.
- **A phone app signed in to several fleets.** State kept per fleet in files with one fixed name each (the outbox,
  drafts, saved conversations) is overwritten or sent to the wrong fleet the moment a second one is added. Solved by
  giving each fleet a prefix for its file names (the first fleet keeps none, so nothing moves on upgrade), a Keychain
  entry of its own, and its own folder of pending pictures; work that outlives a switch (the sender's saves) takes its
  prefix when it starts, and a request that answers after the switch is dropped. The other fleets are followed only
  enough to count the sessions waiting on the person. Lives in `apps/mobile/ios/Fleetlayer/Storage.swift` (`Account`,
  `Files.scope`) and `AppModel.swift` (`leave`, `enter`, `watchOthers`).
  Written: `docs/guides/phone-app.md`.
- **One Swift core for an iPhone app and an Android app.** A second app in Kotlin would mean a second copy of every
  rule (the outbox, the timeline, how sessions are arranged), drifting apart. Solved by building the Foundation-only
  Swift package for Android with the official Swift SDK for Android, behind a facade of four JNI functions that take
  and give JSON as UTF-8 bytes (never Java strings: "modified UTF-8" mangles emoji). Kotlin does the HTTP with its own
  library, certificates and token; the core decides the requests and suspends until Kotlin answers. Footguns found:
  - the Swift toolchain, its Android SDK and the NDK must match exactly, so their versions live in one file the
    container build, the build script and CI all read;
  - `FoundationNetworking` must stay out of the Android build: linked statically it brings libcurl, which wants a TLS
    library that isn't there (`dlopen failed: cannot locate symbol "X509_free"`);
  - a Swift trap (a force-unwrap, a precondition) is a native crash of the whole app, not a Kotlin exception, so the
    facade answers bad input with an error and has a test that feeds it nonsense; the crash's message is in logcat and
    the tombstone, but its Swift frames are named only from the unstripped library, so every release keeps those;
  - it costs about 22 MB of download per ABI, nearly all ICU (Foundation's string comparison and formatting);
  - the test runs on an emulator with no app at all: dex the Kotlin test and start it with `app_process`;
  - Homebrew's `avdmanager` didn't see installed system images ("Valid system image paths are: null"); the one from
    the SDK's own `cmdline-tools;latest` did.

  Lives in `apps/mobile/android-core` (`README.md`, `versions.env`, `licenses/`) and `scripts/on-dev android-*`. Not
  tested: inside a real app (its sandbox, loading the library by name), a device with 16 KB pages, a physical phone.
  Written: `docs/guides/phone-app.md`.
- **Approving with Touch ID or Face ID, so that what's read is what's signed.** A prompt that shows text handed to it
  by whoever launched it can be made to show one thing and approve another. Solved by giving the app only a request's
  ID: it fetches the request, draws the screen from that value, and signs bytes built from the same value (each field
  with its length in bytes, so a line break inside a field can't pass for another field). Two Secure Enclave keys per
  device: one behind the fingerprint or face for approvals, one with no prompt for reads and refusals. Footguns found:
  - a Secure Enclave key on a Mac needs the data-protection keychain, so the `keychain-access-groups` entitlement, so
    a provisioning profile inside the bundle, even for a Developer ID app; automatic development signing makes one;
  - looking a biometric key up must not prompt (`interactionNotAllowed` on the lookup's context), only signing does;
  - macOS writes "<App> is trying to" before the reason, so the reason starts with a verb;
  - a button that then opens the system's Touch ID sheet is one click too many: `LAAuthenticationView`
    (LocalAuthenticationEmbeddedUI) puts the sensor's mark in the app's own window, live as soon as the request is
    drawn, and the context it answered signs with the Secure Enclave key without asking again. The prompt is tied to
    the request on screen: if what's fetched changes, it's withdrawn and started again;
  - a project that sets its default actor isolation in build settings compiles differently on an older Xcode, so the
    code marks its main-actor classes itself;
  - enrolling a device's key through a node, or a command, lets any program running as the person enrol a key of its
    own. Each device enrols itself with its own device token (the Mac app signs in like the phone does), and the key
    counts only after the person's passkey and a "These match" on the sign-in page, which shows the fingerprints the
    device shows;
  - the Mac app's token and addresses are one keychain item in its own access group, not a file: a file could be
    rewritten by another program to send the token to a server of its own;
  - SwiftUI's `webAuthenticationSession` has no window to present from in an app that builds its window with AppKit
    ("Cannot start ASWebAuthenticationSession without providing presentation context"): use
    `ASWebAuthenticationSession` with a presentation context provider;
  - an app with no Dock icon has no Edit menu, so a text field takes no paste until the app sets a main menu;
  - the hash of the request's detail is computed where the bytes are built, from the fetched value, so no caller can
    sign a hash of something else.

  Lives in `apps/approve` (`README.md`) and `apps/mobile/core/Sources/FleetlayerCore/Approvals.swift`. Not tested: the
  Refuse button by automation (no UI scripting for an app with no Dock icon), the Mac's sign-in window returning to
  the app, a Developer ID build on another Mac.
  Written: `docs/guides/phone-app.md`.

- **Publishing an iPhone app from the command line, and what stops the first upload.** Footguns found:
  - a bundle ID first built with a free personal team stays registered there and "cannot be registered to your
    development team" anywhere else, with no way to release it from the paid team's side: pick the publishing team
    before the first build, or take a new bundle ID;
  - automatic signing archives with the team's wildcard profile, so the explicit App ID may not exist yet: App Store
    Connect's New App form lists only explicit IDs, register it first;
  - `xcodebuild -exportArchive` fails with "Copy failed" when a newer rsync (Homebrew's) comes first on `PATH`: run
    it with `PATH=/usr/bin:/bin:/usr/sbin:/sbin`;
  - the app needs a privacy manifest (`PrivacyInfo.xcprivacy`) naming each "required reason" API it touches
    (UserDefaults, file timestamps), and `ITSAppUsesNonExemptEncryption` in its Info.plist or every build waits on
    an export-compliance question;
  - a reviewer can't sign in to a self-hosted fleet: the sign-in screen offers a demo fleet served inside the app
    (an address that can't exist on a network), which is also how someone without a fleet looks around;
  - the upload uses Xcode's signed-in account, whose token can vanish from the keychain ("Failed to Use Accounts",
    "missing Xcode-Token" in the log; seen on 2 Dec 2026 a day after signing in): sign in again under Settings >
    Accounts. An App Store Connect API key with the Developer role can't stand in: it may not use the team's
    cloud-managed distribution certificate.

  Lives in `apps/mobile/ios` (`project.yml`, `Fleetlayer/Demo.swift`, `Fleetlayer/PrivacyInfo.xcprivacy`).
  Written: `docs/guides/phone-app.md`.

## A stop that leaves the message in Claude Code's input line

- **What:** Esc that stops a Claude Code turn before it answered puts the message back in the input box, to be edited.
  Anything that types into the session (a phone, a page, another agent) then finds text it didn't put there and,
  rightly, refuses to type over it, so every later message waits.
- **How it was solved:** (Claude Code 2.1.337, 5 Dec 2026) after the stop, Fleetlayer reads the box for a second or
  so; when it holds something Fleetlayer typed into that session lately, it presses `ctrl+l`, Claude Code's
  `chat:clearInput` binding, and reads the box back empty. Text someone typed in the terminal is left alone, and the
  phone's Clear (`POST /v1/sessions/clear-input`) empties the line on request. Once nothing has run in the turn the
  message comes back; after a tool call, Esc leaves the box empty.
- **Where it lives now:** `crates/fleetlayer-node/src/act.rs` (`clear_restored`, `clear_input`), `docs/protocol.md`
  ("Stop and send now").
- **Footgun, 7 Dec 2026 (sc-10445):** clearing what comes back can lose a message. A stop can also bring back a
  message that was *queued* behind the turn, and Claude Code sometimes puts a queued message back without anyone's
  stop (the turn ended before it answered): it's in the box, unanswered, and nowhere else. Clear only the stopped
  turn's own message (the newest one you typed that wasn't queued: it's in the transcript); hold any other for the
  person, with "send as it is" and "clear" offered on their phone. Recognise yours strictly (its letters, or its first
  line plus a paste pill counting exactly its other lines), and only if you saw it in the queue moments before:
  Claude Code's prompt history (Up) brings back old, answered messages letter for letter.

## Answering Claude Code's question forms from elsewhere: the keys each form takes

- **What:** a phone or page that answers AskUserQuestion has to type what a person would, and the forms differ more
  than they look. A prompt captured only in a hook's memory is also lost when whatever holds it restarts.
- **How it was solved:** (read off Claude Code 2.1.337, 5 Dec 2026, by driving it in tmux) A single choice answers on
  its number; "Type something." is the row after the options (its number, the words, Enter), and "Chat about this"
  sits below a rule (numbered unless previews show). A multiple choice ticks a row per number and leaves the cursor
  on the first row; its "[ ] Type something" row takes words only once the cursor is on it (Down), typing ticks it,
  Tab moves to an unnumbered "Next" and Enter takes it; Tab from an ordinary row goes straight to the next question.
  Beside previews the list has no "Type something" (notes, with `n`, instead) and a number only moves the cursor:
  Enter answers. A form of several questions (a tab bar, `←  ☐ A  ☐ B  ✔ Submit  →`) ends on "Review your answers",
  "1. Submit answers". A plan's "Tell Claude what to change" takes its number, the words and Enter. A permission
  notification also fires while a question shows (6 seconds in): it isn't a permission prompt. Hook state kept in
  memory goes with a restart (Nathan's fleet deploys every commit, so a question asked before a deploy went missing
  while the screen still said blocked): read the transcript's last unanswered `AskUserQuestion` or `ExitPlanMode` back
  when starting, and read a one-question form off the screen when no hook spoke of it.
- **Where it lives:** `plugins/claude-code/fixtures/prompts/` (each form's hooks, screen and keys, read by the
  plugin's, node's and app's tests), `crates/fleetlayer-node/src/act.rs` (`keys_for`, `read_question_form`),
  `plugins/claude-code/src/hooks.rs` (`unanswered`), `docs/protocol.md` ("Answering"). The guide to write: answering
  agents' questions from a phone, and testing a harness's forms with fixtures taken from real screens.

## Showing your own questions in Claude Code's terminal: a plugin above the prompt

- **What:** questions agents ask without stopping (`fleetlayer ask`) showed on the phone and the dashboard, never in
  the terminal where a person spends the day. Claude Code's own question prompt stops the session, so it's no answer.
- **How it was solved:** (Claude Code 2.1.337, 7 Dec 2026) a mod of function hooks: a `ui.render` hook on
  `AbovePrompt` draws the card and the "N questions waiting in other sessions" line; Buttons with `hotkey` digits
  answer from an empty prompt without focusing the band (other keys need ctrl+x tab first); `$.process.spawn` in
  `session.start` runs `fleetlayer ask pending --follow --json` for the session's life, and `$.process.hookEnv()`
  passes the session's ID so the command knows which question is this session's. A folder in `~/.claude/skills/` with
  a `.claude-plugin/plugin.json` loads as a plugin, so it ships with the skills. Gotchas: `atom()` needs literal
  plugin and key strings (a constant for the plugin name fails `claude plugin validate`); a `Text` takes no `key`, so
  tests find it by its words; a test answers `clock.now` itself; an etag over the questions alone (not the session's
  status) keeps every session's long-poll from waking on each status change. Who answers: the plugin runs as the
  agent's own user, so an answer from it could be the agent's; Nathan's call was that a question isn't a security
  event (the agent could skip asking), so it's taken as a message from that session, and anything that needs the
  person's own word is an approval.
- **Where it lives now:** `plugins/claude-code/terminal-skill/` (the mod, its tests), `crates/fleetlayer-control/src/
  fleet_view.rs` (the waiting view), `crates/fleetlayer-cli/src/ask_pending.rs`, `docs/plugins/claude-code-terminal.md`.
  The guide to write: extending Claude Code's interface for your fleet, and long-polling instead of polling.

## Retrying a queued request without queueing it twice

- **What:** a client that waits in a queue over a connection (here `fleetlayer lease acquire --wait`) retries when the
  connection drops. If the server keeps the dropped request for a grace (so the client can come back), every retry
  adds a second request beside the first, and a client that was killed leaves its request holding up the line. Seen
  as two or three waiters from one process after a node restart, and from a probe that killed its waits.
- **How it was solved:** the client makes one request key per request (its pid and a nonce) and sends it on every try;
  the server answers a try with the same key (same holder, same kind) with the existing request. A request nobody waits
  on leaves the line after a short grace (a minute, longer than the client's longest pause between tries), and the
  client withdraws its request on Ctrl-C or SIGTERM. The request's ID goes to the client as soon as it's in line, so
  another process can follow or withdraw it by ID.
- **Where it lives:** `plugins/leases/src/engine.rs` (`request_key`, `WAIT_GRACE`), `crates/fleetlayer-cli/src/lease.rs`,
  `docs/plugins/leases.md`.
- **Written:** `docs/plugins/leases.md`.

## Moving a session to another agent without losing its place

- **What:** handing a Claude Code session's work to Codex (or back) when one provider's plan runs low. Starting the
  new agent beside the old one leaves two agents on one folder (and a tab name taken), and closing the old one first
  risks nothing taking over if the new one fails to start.
- **How it was solved:** `fleetlayer session switch` waits until the old session is idle (never cuts a turn), closes
  it, starts the new agent in the same tab and folder with the handoff note, and resumes the old session by its ID if
  the start fails. Keeping the tab name keeps watches, subscriptions, rules written by tab name and the person's
  sidebar working; the control plane carries the usage tier and the parent across.
- **Where it lives:** `crates/fleetlayer-node/src/switch.rs`, `crates/fleetlayer-control/src/handoffs.rs` (`switch`),
  `docs/usage.md` (Switching a session to another agent).
- **Written:** `docs/usage.md`.

## Keeping optional agents from spending the last of a subscription

- **What:** with several Claude subscriptions and agents that run all day (queue workers, scheduled tidy-ups), the
  week runs out before the reset and the important sessions stop along with the optional ones. Turning optional agents
  off by hand means watching the figures; stopping their scheduler entries and watchers is easy to forget, and they
  wake the agent again.
- **How it was solved:** sessions get a tier; the control plane checks the pool's share of the week left every minute
  (and the day's-rate forecast) and pauses tiers below their thresholds. Pausing is a notice that reaches even a
  blocked session, an interrupt only after a delay (cutting a turn mid-change is worse than ten more minutes), and a
  hold on every automatic message, kept on the node, because sends between sessions on one machine never reach the
  control plane. The hold is told apart from a forged notice by where it came from (the control plane's link), never
  by a label or kind a local sender could copy. Repeat keys keep a scheduler that fires hourly from piling up 50
  copies. The check's last run is on `/healthz`: a check that died would leave sessions paused for good.
- **Where it lives:** `crates/fleetlayer-control/src/pausing.rs`, `crates/fleetlayer-node/src/hold.rs`,
  `docs/usage.md` (Pausing optional sessions).
- **Written:** `docs/usage.md`.

## A second control plane for a company, beside your own

- **What:** someone already running Fleetlayer for themselves sets up a separate plane for their company (its own
  people, policy, audit log, sign-in through the company's Google Workspace, pages on the company's domain), invites a
  colleague, runs shared agent sessions both can chat to from their phones, and later joins the two planes
  (federation). First done for a two-person company on a k3s VM it already ran, Dec 2026.
- **How it's being solved:** the control plane as a k3s app (the release binary fetched and checksum-checked by an
  init container, so no private registry is needed), and the plugins that must run under their own Unix users
  (sign-in, pages, dashboard, AI auth hub) plus the shared sessions on a separate small VM beside it, so no agent sits on
  the machine holding the cluster's secrets. Everything tailnet only except two filtered tunnels (webhooks, pages shared
  by link). Footguns so far: a phone's system Tailscale holds one tailnet at a time, so a person on two companies'
  tailnets needs the app to connect to both itself; the tenant needs its slug before Google sign-in is configured
  (`tenant rename default <slug>`); pushes into the new plane's pages work only from its own nodes until federation, so
  a migration copies files onto the pages machine directly; `scripts/on-dev` takes its own build lease, so a session
  that also holds one by hand deadlocks against itself. `node add` for a node that's already enrolled replaces its token, so a setup script must
  skip nodes whose token it already stored, or the running node is locked out. Nodes enrolled before anyone signed
  up have no owner, and once a second person joins, an ownerless node reaches only what nobody owns (sc-9040): give
  the service nodes `--owner tenant` and the shared sessions' node `--owner team:<name>` when enrolling them.
- **Where the knowledge lives now:** the deployment's own runbook in the company's infrastructure repo; Fleetlayer's
  guide to write: "A second control plane" (server-setup, sign-in, moving, phone), after the setup is finished.

## Your own plane and your company's: what goes where

- **What:** a founder runs agents for their company and for their own life, on the same laptop, the same home
  server and the same Claude accounts (which the company may pay for). Once a colleague joins, "which plane does this
  agent belong to?" comes up for every agent, and the obvious answers are wrong. Worked out in Dec 2026 for a
  two-person company whose plane runs on the founder's home server.
- **How it's being solved:**
  - **Place things by whose work they are, not who pays or which machine.** The founder's work mailbox belongs on
    the company's plane, their personal mailbox on their own. Most of a founder's agents turn out to be company work,
    so their laptop user and their main agent user are homed on the company's plane, and a small personal plane keeps
    the personal mailbox, notes and money.
  - **Privacy between colleagues comes from ownership within the company's plane.** Each person's agents run on nodes
    they own, private by default (others don't see even their names), shared one session at a time with a person or a
    team. Shared team agents (CI failures, error triage, support) run on a team-owned machine or Unix user. An admin is
    trusted by definition: being one doesn't open other people's things, and the design doesn't defend against admins.
  - **A machine's layers can belong to different planes.** The agent that looks after the hardware a company plane
    runs on stays on the owner's plane, so an outage of the company's plane doesn't cut off the agent that fixes it;
    the company's plane shares its health and alerts with it, and it offers a narrow set of actions (VM status,
    restart) across.
  - **Work that needs both sides is two agents, not one with every key.** Personal tax needs company records: a
    personal finance agent asks the company's finance agent, which prepares the report and shares only that, by message
    and file. Each agent holds only its side's sign-ins. One rule on each plane sets the direction: the personal agent
    may message the company's, and the company's may only reply within a day of the last message.
  - **Sign-ins that span both sides need a decision each.** A bank login holding personal and company accounts stays
    with its owner, and a scheduled job delivers the company's statements to the company's side. A single-player tool
    gateway signed in to both sides makes any agent that can use it a bridge, so each side's agents need their own
    tokens or a gateway that limits accounts per caller.
  - Footguns: a node can't belong to two planes (any process of its Unix user can act as all its sessions), so a
    machine doing both runs one Unix user per plane, or labels sessions by whose work they are; files across planes
    need more than messages.
- **Where the knowledge lives now:** the federation design (stages 1 to 3: plane key, peer link, messages across with
  reply windows) and the company's own plane runbook. Guide to write once federation ships: "Your own plane and your
  company's".

- **A demo mode that reviewers and the public see is not a test fixture.** The made-up conversation carried numbers
  the UI tests find their place by ("Answer 150."), and App Review and anyone tapping the demo would have read them.
  Solved by adding the numbers only under the tests' launch argument. The same pass found fenced code collapsing onto
  one line with its language tag showing (inline-only Markdown): fences are now split out and kept as written. Lives
  in `apps/mobile/ios/Fleetlayer/Demo.swift` and `SessionView.swift`. Also: App Store Connect now asks for iPhone
  screenshots at 1206 × 2622 (6.3") rather than the 6.9" size; take them on that simulator.
  Written: `docs/guides/phone-app.md`.
- **iPhone screenshots that stay current, from CI.** Hand-taken App Store pictures went stale within days (the Usage
  screen changed twice). Solved with one XCUITest that walks the demo fleet light and dark on a CI simulator and sends
  the pictures to VisualCI as their own suite (`--name ios`); approved ones are published at stable URLs that
  fleetlayer.ai/screenshots and the listing use. Footguns on the way: relative-time formatting in SwiftUI and
  Foundation always counts from the real clock (so a fixed demo moment needs a formatter given the moment), a pulsing
  status dot made two runs differ, `XCUIDevice.shared.appearance` didn't make the app dark (its theme setting at launch
  did), time zone and locale must be set in the launch, and a job skipped when the app didn't change must still send an
  empty `--subset` build so the check arrives. Lives in `.github/workflows/ios-screenshots.yml`,
  `apps/mobile/ios/UITests/ChatTests.swift` and `Demo.swift`.
  Written: `docs/guides/phone-app.md`.
- **Crash reports from an iPhone app without collecting more than crashes.** Sentry's Cocoa SDK sends a lot by default:
  breadcrumbs, network and HTTP-failure capture, app hangs, sessions, performance traces, and on every event a user ID
  (its install ID) and an `app.device_app_hash` that tells one phone's reports apart. Solved by switching each off,
  stripping the user, request, hash, Objective-C exception reasons and install paths in `beforeSend`, turning on the
  project's "Prevent Storing of IP Addresses" (Sentry still guessed the sender's town from the connection with
  `sendDefaultPii` off), a Settings switch (on by default), and the DSN given only on
  the command line so a fork's builds report nowhere. The App Store's privacy answers and the app's privacy manifest
  must both declare Crash Data, not linked, before the build is submitted; the debug symbols go up with
  `sentry-cli debug-files upload`. Lives in `apps/mobile/ios/Fleetlayer/CrashReports.swift` and
  `apps/mobile/ios/scripts/publish`.
  Written: `docs/guides/phone-app.md`, `docs/app-privacy.md`.
- **A new app's first App Store review comes back "Information Needed" (Guideline 2.1), demo mode or not.** Two hours
  after submitting, Apple asked for six things in the review notes: a screen recording made on a real iPhone (from
  launch through the usual flow, sign-in included), the app's purpose and audience, how to get in, the outside
  services it uses, regional differences, and anything regulated. Solved by putting all six in the notes before the
  first submission next time, numbered as Apple numbers them, and attaching the recording under App Review
  Information. For a client of a server people run themselves, say plainly that there's no account with the publisher
  (so no demo login and no account deletion) and that the software is open for anyone to install (Guideline 3.2).
  Written: `docs/guides/phone-app.md`.
- **Build slots held after the build (1 Dec 2026).** Most 20-minute waits for a shared build machine were slots held
  and unused: an agent took a lease in its session (`acquire` without `--pid` ties it to the session, so it lasts until
  the session idles past the kind's idle limit or the TTL), finished, and never released; one script read its lease's
  ID from `acquire`'s waiting line, which named another session's lease first, and released that one instead. Solved
  with `fleetlayer lease run <kind> -- <command>` (held only while the command runs), holder-only release, waiting
  lines without other leases' IDs, a short `idle:` on light kinds, held-but-idle time counted apart from real waits,
  and a kind's `alert` for when builds really wait. Where it lives: `docs/plugins/leases.md`, the leases skill,
  `docs/guides/shared-build-machines.md`. Written: `docs/guides/shared-build-machines.md`.
- **A new agent in a new folder stops at Claude Code's folder trust screen.** Starting Claude Code in a folder it
  hasn't been told to trust (a scratch folder, a fresh worktree outside a trusted parent) shows "Is this a project you
  created or one you trust?" before anything else: no hooks run, so the agent can't report anything, and the session
  waits for a person. Fleetlayer reads the screen and shows it as a `startup` prompt (the folder and the choices);
  it's answered in the terminal. Avoid it for unattended starts by trusting the parent folder once, or starting in
  folders already trusted. Written: `docs/protocol.md` (prompt kinds); to write: a section in the guide on starting
  sessions.
- **Codex and Gemini CLI can stop at a start-up screen that looks idle.** Codex shows "Hooks need review" whenever a
  hook is new or changed since it was last trusted (a plugin that installs hooks, an edited hook script), and "Welcome
  to Codex… Choose how you want to use Codex." when it isn't signed in; Gemini CLI asks "How would you like to
  authenticate for this project?" until it's set up. A session manager like herdr takes these menus for an idle
  agent, so a start said "Started" and messages waited on a menu. Fleetlayer now reads them: `session start` fails
  with which screen and what to do (the tab left open), and the session shows blocked with a `startup` prompt until
  it's answered in its terminal. Avoid them for unattended starts: sign each agent in once per Unix user (`codex
  login`, `GEMINI_API_KEY`), and after changing hooks, run Codex there once to trust them. Written: `docs/protocol.md`
  (prompt kinds), `docs/harnesses.md`; to write: a section in the guide on starting sessions.
- **Config management and files agents edit don't mix.** An agent added a one-off reminder to the scheduler's
  settings file, and the next deploy's config management (which writes that file from a template) rewrote it and
  dropped the entry; it was recovered from the agent's transcript. Give agents a folder of their own beside any file
  a deploy owns: the scheduler reads `scheduler.d/*.yaml` and agents add there with `fleetlayer-scheduler add`, while
  the template owns `scheduler.yaml` alone. Written: `docs/plugins/scheduler.md`, the scheduler skill; to write: a
  section in the guide on running Fleetlayer under Ansible or Nix (which files a deploy may own).
- **Codex asks about each new folder before it starts.** Codex 0.172 shows "Folder access … Trust this folder?" in a
  folder `~/.codex/config.toml` doesn't trust, and answering it in the TUI trusts the whole Git repository from its
  root (`[projects."<repo root>"]`). An entry for the exact folder works too, even inside a repository, which is what
  Fleetlayer's harness plugin writes before a start (refusing `/`, the home folder and shared folders). Codex itself
  writes more settings into the same file (`[tui]`, notices), so an edit must keep the file as it is. Written:
  `docs/plugins/{pi,codex,opencode,gemini,cursor}.md`; to write: the starting-sessions guide.
- **A service that shows one person their events needs a token scoped to them.** A plain read token reads every
  event body on every channel (access requests, Matrix rooms, prompts), and a shared dashboard model shows every
  viewer all of it. Give a deck or a bridge `token add --scope read --owner <person> --channel …`; note that people
  match only policy rules that name them, so a member sees a channel's events only through a rule like
  `{who: "person:sam", can: subscribe, to: ["channel:rooms.*"]}` (admins see them all). Written:
  `docs/events.md`, `docs/access-control.md`; to write: a section in the guide on building on Fleetlayer's API.
- **Searching what agents did across the fleet.** Each node indexes its own transcripts (`transcript-index.db` in its
  state folder, 0600, secrets scrubbed before they're stored); tool output stays out unless `transcript_index:
  {tool_output: true}`. A first index of a long history takes a few rounds (256 MB a round), during which searches scan
  and say `indexing`. Moving a node moves its index with its state folder; deleting the file rebuilds it. One SQLite
  finds corrupt (FTS5 "corruption on page …", seen on a rented box in Dec 2026 with no second writer, disk error or
  snapshot to blame) is moved aside as `transcript-index.corrupt.db` and rebuilt by the node itself; corrupt again
  within a day is a health problem, worth checking the disk. Written:
  `docs/protocol.md` (transcript search); to write: a guide on finding past work across the fleet.
- **Nodes without an owner are invisible to people.** The first live say from the dashboard was refused (403) because
  every node had been enrolled with no owner, and people read only what they own (admins included). Enrolment now
  sets the owner (the only person, or asks), the first admin to sign up gets the nodes `fleetlayer up` enrolled
  before them, and `node list`, `token add` and the dashboard's Machines page name ownerless nodes once anything reads
  as a person. Written: `docs/sso.md`; to write: the guide on adding people (owners first).
- **An agent that exits leaves its herdr pane, and herdr can start it again.** When a Claude Code session ends but
  its tab stays (it exited, or something ended the process instead of closing the tab), herdr keeps a shell there and
  can resume the same session in it by itself, while Fleetlayer resumes it in a new tab: two agents on one
  transcript. Solved: the herdr plugin refuses a tab name that's already open (start and resume), and the node's
  health reports one session ID listed in two places. Advice: close sessions by closing their tab (`fleetlayer
  session close`), never by ending the agent. Written: `docs/guides/day-to-day.md` ("What it won't do").
- **A new machine's agents wait on Claude Code's first-run screens.** On a fresh user, Claude Code's first start shows
  its theme picker, sign-in and security notes, and herdr may have no workspace yet: every unattended start waits for
  nothing. Solved: the herdr plugin reads the pane when Claude Code doesn't get ready and fails the start with which
  screen and what to do; it creates a workspace when herdr has none. Setup: run `claude` once per agent user and
  finish it, or set `hasCompletedOnboarding` in `~/.claude.json` with a Claude token (homeserver's IaC does this).
  Written: `docs/requirements.md` ("What you need"); to write: the new-machine section of the unattended agents guide.

## Previewing a site on a machine that also runs Fleetlayer's own pages

- **What:** an agent serves a preview (a site build, a dev server) on a machine that also hosts the dashboard, the
  control plane or the sign-in service, and opens it through the person's shared browser. The browser guard refuses
  it: it matches the fleet's own hosts by address on any port, so `http://<that machine>:4399/` counts as one of
  Fleetlayer's control pages, where an agent may never act as the person.
- **How it was solved:** a headless browser on the same machine (Playwright's Chromium against `localhost`) for
  screenshots at each width, in light and dark, or serving the preview under another name than the fleet's hosts.
  Per-port matching in the guard is the change to make if this keeps coming up.
- **Where the knowledge lives now:** the browser guard (`crates/fleetlayer-node/src/browser_guard.rs`) and its refusal
  message; the homepage QA for sc-8333 used the headless route.
- **Written:** `docs/guides/browser.md`.

## `acl test` says "allow" for a subscriber the people channel will refuse

- **What:** a deployer tests their policy with `fleetlayer-control acl test` and adds a case expecting an agent to be
  refused `subscribe` on `channel:people`. Under `default: allow` the case fails: `acl test` reports "allow because
  default". At run time the agent is refused anyway: the control plane only lets a plugin subscribe to `people` when a
  rule names it exactly and its node has the `event.subscribe.people` grant. `acl test` checks the policy's rules alone,
  not that extra check, so it looks like a hole that isn't one.
- **How it was solved:** on DocSpring's plane, a `deny` for everyone except the named notifier
  (`who: "*", except: plugin:slack@<node>, can: subscribe, to: channel:people`), which makes the policy itself say what
  the control plane enforces, so `acl test` agrees. Harmless either way, and clearer to read.
- **Where the knowledge lives now:** `docs/events.md` (People: mentions and shares) on the exact-name rule. Since
  sc-8626, `acl test` and `acl explain` apply that rule themselves (`Compiled::people_refusal`, shared with the live
  check), so the extra `deny` is no longer needed for the test to agree.
- **Written:** `docs/events.md`.
- **Rollouts and the shared browser.** Restarting the control plane or an agent's node used to end every agent's
  browser connection, and the laptop then closed their tabs, losing a form an agent was filling in. Solved: the laptop
  keeps a session's Playwright server for `reattach_secs` (10 minutes) after its connection ends and hands it back to
  the session's next connection, tabs and all; the laptop's own node restarting leaves a working session's tabs open.
  For people rolling out often (a fleet that follows main): roll out while agents aren't mid-form, or expect them to
  pick up where they were. Written: `docs/guides/browser.md` ("Leftover tabs"); to write: a line in the upgrade guide.
- **A Mac's hostname follows the network.** DHCP can rename a Mac (`Mac.home` one day, `MacBook-Pro-3` the next), and
  anything keyed by hostname then splits in two, leaving a stale entry behind. Solved for capacity readings: the
  plugin keys a Mac by its LocalHostName (Sharing settings), and leases' node-name match ignores stale readings.
  Advice: set the Mac's name in Sharing settings, and name nodes explicitly in node.yaml (`name:`) rather than by
  hostname. Written: `docs/plugins/capacity.md`, `docs/plugins/leases.md`; to write: a line in the laptop guide.
- **A rented build box that pauses itself when idle.** A second build server rented by the hour costs money while
  nobody builds, so its owner deletes it (after a snapshot) when idle and recreates it when builds queue. Two traps:
  a paused box's slot looks free, so a lease would start and the build would fail to reach the box; and an idle
  signal from a metric alone can fire while someone holds the slot between steps. Solved: the lease kind's `admit`
  on the box's machine fails closed while the box has no node (no fresh reading: nothing starts, callers queue),
  `lease.queue` and `lease.idle` say when to bring it back and when it can go, and a capacity watch with
  `unless_lease` never calls the box idle while its lease is in use (a missing lease reading counts as in use).
  Written: `docs/plugins/leases.md` (the worked example), `docs/plugins/capacity.md` (watches), `docs/events.md`;
  to write: a guide to renting overflow build capacity end to end (the Terraform for the box, its node, the owning
  session's subscription). Then the box should take builds only as overflow, or it's never idle: a lease pool
  (sc-8689) tiers the kinds, and the owner marks the box's kind down before deleting it (`lease kind down`), which
  needs no node on the box. A reachability probe was rejected: a deleted box's address can come back as someone
  else's machine.
  A third trap (sc-9071): someone asking for the paused box by name waited in its line for nothing, since the pool's
  overflow only wakes a member when the pool is full. Now a down kind without `alert_wait_after` refuses such a
  request at once and names its pool, and one with it trips its `lease.queue` after that long so the owner starts the
  box. Give a rented box's kind `alert_wait_after` if its owner should start it for people who ask for it by name.
- **secretspec's provider protocol is strict, on purpose.** Writing an out-of-tree provider for secretspec 0.21 (the
  Secret Provider Protocol, version 1): every request carries `_meta.deadline_unix_ms` (clamped to 300 s), request
  IDs must strictly increase, unknown members in `params` are errors, a miss is `{"status": "missing"}` while a refusal
  is an error (never a miss: a fallback provider would quietly cover it), and errors carry only a stable `kind`, never
  backend text. Approval that outlasts the deadline answers `interaction_required` with an opaque interaction ID; the
  host never retries by itself. The provider is found through a claim file (`<scheme>.secretspec.json` in
  `providers.d`) naming an absolute executable, run as `<executable> provider` with a trimmed environment (list extra
  variables in the claim). It refuses a claim, binary or any folder above them that a group or the world can write
  (found testing with secretspec 0.21.1: a umask of 002 makes both). Solved by `fleetlayer provider` and `fleetlayer
  secrets secretspec-install`, which writes the claim 0644 and names unsafe folders. Written:
  `docs/guides/secretspec.md`; to write: a guide for moving a repo from `op run` scripts to secretspec.
- **Machine identity for a secrets store without a stored token.** Agents reading OpenBao (or Vault) usually hold a
  long-lived token per agent. Instead, each Fleetlayer node gets a short-lived JWT about itself from the sign-in
  service, and OpenBao's JWT auth method trusts that issuer. Traps found designing it, each now handled:
  - The issuer's people client called `openbao` gives ID tokens `aud: openbao`, so the workload audience must differ,
    and roles bind `token_use` too.
  - A control plane that vouched for nodes could have minted identities for any of them. Instead, the node signs with
    its own key, pinned by the sign-in service after a person confirms it.
  - Roles must bind the tenant's ID, never its name.
  - Within one OpenBao policy only the most specific path pattern applies, so a deny beside a broad grant
    (`data/*` with `data/+/ask/*` denied) doesn't hold. Ask-each-time items get a KV mount of their own that no plain
    policy names. A JWT role's maps (`bound_claims`) can't be given as `key='{json}'` on `bao write`: write the role as
    a JSON body. Both were found by testing the printed commands against `bao server -dev`
    (`scripts/test-openbao-config`).
  - When a service checks a person's yes so that a compromised control plane can't forge it, everything the person
    compares must come from that service, not be relayed from the control plane. A "these fingerprints match" page
    works out the fingerprints from the keys itself and pins the key it showed (kept server-side under an ID the
    form carries), never one it reads again afterwards. A passkey confirmation records what its page showed (kept
    server-side, carried to the passkey ceremony) and refuses if the request reads differently when the passkey is
    in. Fields a person reads go into the text unambiguously (JSON strings, the command as a list), with line breaks
    and characters that don't show refused. Found by an independent review of the ask-each-time approvals.
  - OpenBao doesn't check `jti`, so a JWT can log in again until it expires: keep lifetimes short.
  - Keep `jwt` out of `audit_non_hmac_request_keys`.

  Written: `docs/guides/openbao.md`, `docs/plugins/signin.md` (Tokens for nodes). To write: the same token for AWS,
  GCP and Azure workload federation.
- **A machine you recreate from cloud-init needs a node token, and providers keep `user_data`.** A long-lived token
  can't go in cloud-init or an image. Fleetlayer's answer (sc-8724) is a one-time join token placed over SSH, traded
  at first contact for the node's own token with its key pinned in the same call, and a token rotation over the link
  that drops the old token only once the node has kept the new one. Two footguns found building it:
  - an identity that a token's hash derives from (the sign-in service's OpenBao pin used to) breaks on every
    rotation, so enrolment needs its own ID: new for a new machine, kept across rotations;
  - a rotation whose answer is lost can leave the node holding a token the control plane doesn't know, so both tokens
    must work until the node links with one of them.
  Lives in docs/guides/recreated-machines.md. Written: `docs/guides/recreated-machines.md`.
- **A service that vouches for machines must not take its admins from the system it guards against.** The sign-in
  service confirmed node keys for anyone the control plane called an admin, so a compromised control plane could
  make one (sc-8741, from an independent review). It now keeps its own list, which the control plane can only narrow,
  filled by the operator on the sign-in machine and then by listed admins with a passkey. Seeding it from earlier
  confirmations would have kept the trust the control plane granted, so it starts empty, and `/healthz` says how to
  add the first admin. Lives in docs/guides/openbao.md and docs/plugins/signin.md. Written: `docs/guides/openbao.md`.
- **A build that runs in the background must not hold its slot with a stand-in process.** `scripts/build-images` tied
  its lease to a `sleep 7200` that a watcher killed when the build's status file appeared; when the watcher didn't
  (an SSH check with no timeouts), the slot stayed held for an hour after the build failed. Now a waiter holds it
  through `fleetlayer lease run` and ends when the status appears, so its exit, however it happens, frees the slot.
  The same failure came from a Rust compile inside `docker build` (BuildKit), which has no memory cap: build in a
  capped `docker run` container and wrap the binary in the image afterwards. Lives in the shared build machines guide.
  Written: `docs/guides/shared-build-machines.md`.
- **A signature should say which fleet it's for, from the signer's own record.** Approver devices signed a request's
  ID, asker, target and detail, but not the fleet, so one key enrolled in two fleets could have its signature replayed
  across them by a control plane that minted a matching request. Adding the tenant to the signed bytes isn't enough if
  the device copies it from the request: it must come from what the device saved when it paired, with the request's
  claim only compared. Keys paired before that save it once on first use. Lives in docs/approvals.md.
  Written: `docs/approvals.md`.
- **Letting a remote agent edit a person's own instructions file without trusting the server in between.** A VM agent
  can't reach the laptop's global CLAUDE.md; routing changes through the control plane would let a compromised one
  write it. The node that holds the file applies a change only when the person's own device signed exactly that diff
  (checked against keys pinned at their sign-in service, fetched by the node itself) against the file as it is on
  disk; per-file opt-in in node.yaml, backups before every write, and the per-machine file never touched. Lives in
  docs/guides/agent-instructions.md ("Your own file").
  Written: `docs/guides/agent-instructions.md`.
- **Trust on first use isn't enough when the network chooses who's first.** The AI auth hub's machines pinned its bundle
  signing key on first sight; a control plane that's been taken over (it names each bundle's sender) or any node that
  reached a fresh machine first could pin its own key for good. Now a machine trusts only the key its own config names,
  printed by the hub; a routine key change is a statement signed by the old key, which machines follow for 30 days,
  and a stolen key is replaced by config, since a thief could sign a statement too. Lives in
  docs/plugins/ai-auth.md and docs/guides/ai-accounts.md.
  Written: `docs/guides/ai-accounts.md`.
- **A browser code editor under a strict content security policy.** CodeMirror 6 adds its styles as a `<style>`
  element in a document, which `style-src 'self'` refuses, so the editor shows unstyled (line numbers stacked above the
  text). Mounted in a shadow root, it uses constructed style sheets instead, which the policy allows, and the page's
  CSS custom properties still reach it; no `unsafe-inline` needed (sc-8878). Lives in plugins/pages/editor/src/editor.js.
  Written: `docs/guides/agents-building-software.md`.
- **A same-site check that wants an Origin header must be a POST.** Browsers send no Origin with a same-origin GET,
  so an editor request checked like the chat's (token header plus Origin) was refused as "didn't come from the page"
  only when it was a GET. Every editor request is a POST. Lives in plugins/pages/src/edit.rs.
  Written: `docs/guides/agents-building-software.md`.
- **Keeping a page's history out of the synced vault.** Pages live in a vault agents write and phones sync, so its
  versions are kept by the pages service in its own state folder (content-addressed and compressed, files read without
  following links), never as `.history` folders or a git repository in the vault. Lives in docs/plugins/pages.md
  ("History").
  Written: `docs/plugins/pages.md`.
- **A service that keeps per-caller processes for reuse must key each one by its own identity.** The node keeps a
  tool's server for its caller to come back to, under one entry per tool and caller. When two of a caller's
  connections ended together, the second replaced the first's entry; the first's deadline then removed the second's
  entry, and the second, finding its entry gone, took itself as handed over and waited for good: its process lived
  for the node's life (3 Dec 2026, about 1,000 open files in four hours). Each kept server now has its own channel and
  ID; being replaced closes the channel, and a server only ever removes its own entry. The node counts its own open
  files in its health check, since a node handling secrets is non-dumpable and its user can't list them from outside.
  Lives in crates/fleetlayer-node/src/tools.rs and fds.rs.
  Written: `docs/guides/agents-building-software.md`.

- **An ACP client must handle an agent's notifications in order, and end a turn after them.** An ACP agent streams its
  answer as `session/update` notifications, then answers `session/prompt`. A JSON-RPC library that handles each
  notification in a task of its own (Fleetlayer's did) can reorder the chunks, and a turn's end handled apart from them
  is written before its last words: the transcript lost "pong: hello" in the first test. Handle notifications one at a
  time in the read loop (`Handler::notifications_in_order`) and send the turn's end through the same channel as the
  updates. Where it lives: `crates/fleetlayer-plugin/src/lib.rs`, `plugins/acp/src/agent.rs`, `plugins/acp/src/host.rs`.
- **Something that runs agents has to outlive what restarts often.** A fleet that follows main restarts its nodes about
  every half hour; anything a node starts as its child (a plugin's agents, a shared tool's server, the browser bridge)
  ends with it, cutting turns and losing tabs. Fleetlayer's answer is a small per-user service for each (the ACP agent
  host, the tool keeper): a dumb pipe holding the processes, set up by the node only when it's installed as a service,
  moving to a new binary only when idle, and reporting in the node's health. Where it lives: `plugins/acp/src/host.rs`,
  `crates/fleetlayer-node/src/keeper.rs`, `docs/plugins/acp.md`, `docs/guides/browser.md` (The tool keeper).
- **A process-wide flag in a test binary is shared by every test.** The keeper's "the node is leaving" was a static;
  another test's shutdown set it, and the adoption test's server was never stopped (CI red on main). State that
  belongs to a node belongs on the node. Where it lives: `crates/fleetlayer-node/src/tools.rs` (`Connections::leaving`).
- **A session with no session manager is named by its harness.** The registry took a session's tab only from its
  session manager, so a session an ACP plugin runs had no name and `fleetlayer transcript <tab>` couldn't find it; and an
  ended session resumed under its old ID stayed marked ended until a session manager listed it. A harness plugin that
  says `running: true` now names and revives it. Where it lives: `crates/fleetlayer-node/src/sessions.rs`.
- **Security email needs a sender nobody else can read, and events that carry the address.** The control plane holds
  no mail credentials, so the provider's password lives with a mail plugin on a node of its own Unix user, and the
  control plane puts each person's verified address in the event (the `security` channel, subscribable only by a
  plugin a rule names). Gmail takes an app password (Security, 2-Step Verification, App passwords), never the
  account's own; Postmark needs DKIM and Return-Path records for the sending domain. A sign-in email for every sign-in
  is noise: mail only a new device or network, and remember the first one without mailing. Where it lives:
  `docs/guides/security-email.md`, `docs/plugins/mail.md`, `plugins/mail/`.

- **Building plugins in one Rust workspace: rustls's crypto provider.** A rustls client picks its crypto provider
  by itself only when exactly one of rustls's `ring` and `aws-lc-rs` features is on, and cargo turns features on for
  everything built together. Adding a plugin whose dependency asks for the other provider makes every binary built in
  the same workspace panic on its first TLS connection ("Could not automatically determine the process-level
  CryptoProvider"); the node then stays unlinked. Solved by keeping every dependency on `aws-lc-rs` (lettre's
  `aws-lc-rs` feature, not `ring`) and a test that fails when both are on. For anyone writing plugins: build a
  release the way it ships (the whole workspace) before deploying, and check `cargo tree -i ring -e features`. Where
  it lives: `crates/fleetlayer-node/tests/tls_provider.rs`, `crates/fleetlayer-cli/tests/tls_link.rs` (the real node binary up to a TLS handshake), `plugins/mail/Cargo.toml`.

- **A key the control plane must use but shouldn't hold.** The plane's federation key signs its card and, later, its
  link proofs, so it has to be online, but a control plane holding it in plain text gives it to anyone who takes the
  control plane over. It lives with a signer plugin on a node of its own Unix user. The signer builds what it signs from
  its own state (so a compromised control plane can't change the card) and signs only a few kinds of statement, rate
  limited and logged. The recovery key is handed out once at setup, to a file only the signer's user can read, for the
  person to move into their password manager. Where it lives: `docs/plane-identity.md`, `plugins/plane-signer/`,
  `crates/fleetlayer-plane/`.

## Starting a Kotlin Multiplatform app with shared Compose screens (late 2026 versions)

Four footguns met setting up the phone app's Kotlin Multiplatform project (sc-9048), each a hard failure:

- **AGP 9 needs its own plugin for a multiplatform module.** `com.android.library` beside the Kotlin Multiplatform
  plugin isn't supported any more: the shared module takes `com.android.kotlin.multiplatform.library` and an
  `android { }` block inside `kotlin { }`; the app module takes `com.android.application` with no Kotlin Android
  plugin (AGP builds Kotlin itself).
- **Compose 1.13 needs Android API 37.1 or later**, a minor API level: `compileSdk { version = release(37) {
  minorApiLevel = 2 } }` in both modules, the SDK package `platforms;android-37.2`, and command-line tools new enough
  to know it (17093898; 11076708 can't install it).
- **Compose on iOS stops at launch without `CADisableMinimumFrameDurationOnPhone`** set to true in Info.plist: an
  uncaught Kotlin exception, no screen. With xcodegen, put it under the target's `info.properties`.
- **A generic simulator build asks for an Intel slice** the shared framework doesn't have (only `iosSimulatorArm64`
  is built): "Unknown iOS simulator arch: 'x86_64'". Set `EXCLUDED_ARCHS[sdk=iphonesimulator*]` to `x86_64`. Building
  for one named simulator hides it locally; CI's `generic/platform=iOS Simulator` finds it.

Two more that aren't build failures:

- **The iPhone app ships Skia and its libraries.** Compose on iOS links Skiko statically, and with it Skia, ICU,
  HarfBuzz, libpng, libjpeg-turbo, libwebp, Expat, zlib, Adobe's DNG SDK and piex (list the `.a` files in the
  `skiko-ios*` klib's `default/targets/*/included/`). Their licences want their notices shown with the binary, so the
  app needs an acknowledgements screen before it goes to the App Store. Android uses the platform's Skia and bundles
  none of them. Check licences from the POMs in Gradle's cache, not from a guess: the Android Gradle Plugin's own
  dependencies bring an MPL 1.1 library and a dual-licensed LGPL/Apache one, build-time only.
- **A container started inside a systemd scope isn't in that scope.** `systemd-run --scope … docker run` caps only the
  docker client; the build runs under dockerd. Pass the slice and cores to docker as well (`--cgroup-parent=<name>.slice`
  with docker's systemd cgroup driver, `--cpuset-cpus`), as `scripts/on-dev` does for its container builds.
- **CI's Gradle cache that never saved, and Maven Central's 429s.** Gradle run in a container writes its cache as
  root, some files readable by root only, so `actions/cache` can't read them to save ("Cannot open: Permission
  denied") and every run downloads everything again. On GitHub's shared runners Maven Central then sometimes answers
  HTTP 429, which shows up as "could not resolve plugin" with no reason given. Hand the files back to the runner
  (`sudo chown -R`) in an `if: always()` step after the build, and give the cache `restore-keys` so a version bump
  starts from the previous cache.
- **Default main-actor isolation and SDK callbacks.** With `SWIFT_DEFAULT_ACTOR_ISOLATION: MainActor` (Xcode's default
  for new apps), a closure written in an ordinary type is main-actor isolated, and Swift checks that at run time. An SDK
  that calls it on its own queue (Sentry's `beforeSend`) stops the app in `dispatch_assert_queue`. Make such callbacks
  `nonisolated` functions.

Where it lives: `apps/mobile/` (settings.gradle.kts, shared/, androidApp/, iosApp/project.yml, kmp-versions.env),
`scripts/on-dev kmp` (and its `docker_opts`), `.github/workflows/mobile.yml`, NOTICE.
- **A policy test that passed while the live plane refused.** `acl test` used to decide without a tenant, so what an
  agent reaches under `default: allow` (sc-9040) was always true there, and a change that refused real requests (a
  service's path read as a person's, `service:workload/<name>`, `service:leases/<kind>/…`) passed every deployer's
  test. Now `acl test` decides in the control plane's tenant when its database is there, or offline in one made up from
  each case that gives an `owner`, with every node it names owned by that owner. For the guide on testing a policy: run `acl test` on
  the control plane's machine too, not only in CI, and give cases about other people's things an `owner`. Where it
  lives: `docs/access-control.md` (the `acl test` row), `crates/fleetlayer-control/src/policy.rs` (`run_cases`).

- **Sharing a session means sharing that session, never its tab.** Tabs get renamed and reused, so a share made by a
  tab's name (`fleetlayer session share review --with dana`) keeps the running session's ID: a renamed or resumed
  session keeps it, and a new session started in the same tab is private again, which surprises someone who expects
  "the review tab" to stay shared. A chat share lets the grantee answer permission prompts, which approves what the
  agent asked to do, so only a person makes one (an agent's is refused: a prompt-injected agent could otherwise hand
  out approval power), it never reaches agents, and it holds only while the sharer could still attach and answer
  outright (sc-9038). A stopped session can stay in its node's list, so a tab name must resolve to the one live
  session, or a share would carry to the next session in the tab. Where it lives: `docs/access-control.md` (Session shares),
  `docs/guides/working-with-your-team.md` (Share a session), `crates/fleetlayer-control/src/shares.rs`.

- **Joining two control planes without a trusted third party.** Two admins who know each other but not each other's
  servers need to connect their planes without either trusting a hosted directory. Solved with a one-time invite (only
  a hash kept), a commit-then-reveal exchange so the second mover can't steer the result, and a four-word code each
  admin reads to the other over a channel they already trust; a wrong code ends the join. The same pattern fits any
  pairing of two servers. Where it lives: `docs/connected-fleets.md`, `crates/fleetlayer-plane/src/join.rs`,
  `crates/fleetlayer-control/src/peers.rs`.
- **Moving a recovery key into a password manager without an agent ever seeing it.** The setup writes the key to a
  file only a separate Unix user can read; a person (or a session signed in as them, with their own password manager
  sign-in) pipes it into a new item with jq and the password manager's CLI, printing nothing, then shreds the file.
  Don't use a vault that agents' tokens can read or that is mirrored into the agents' secrets store. Where it lives:
  `docs/plane-identity.md`.

- **Moving long-lived secrets to post-quantum encryption without a re-pinning hole.** Secrets sealed with X25519
  today can be recorded and opened after a quantum break. Adding a post-quantum key to nodes that were pinned long ago
  would reopen "trust on first sight" for whoever controls the relay. Solved by sealing twice (the new post-quantum key
  inside, the old pinned key outside), pinning the new key on first sight, and having each node prove it holds the new
  key with a probe before any real secret goes; a key that goes missing later counts as changed. And rotate what
  crossed before, since recorded ciphertext can't be fixed. Where it lives: `docs/credentials.md`
  (Post-quantum sealing), `crates/fleetlayer-node/src/pq.rs`.

- **Lending your signed-in browser to a teammate's agents.** On a plane with several people, a rule that gives your
  browser (or folders agents may write to) to someone else's agents hands them your signed-in sites and files, and a
  fleet that turned approvals off (`ask: []`) would let it happen with nobody looking. Such tools are now sensitive
  (sc-9039): a rule grants one to someone else's agents only with `confirm_sensitive: true`, every such rule is a
  warning in the log and on `/healthz`, and where an `ask:` rule asks, the approval is a strong one, the tool owner's to give, held for one connection (a day at most) and never renewed by use.
  Footguns found on the way: a renewing approval and a once-per-connection hold both outlive what "for 2 hours"
  promises unless the stream itself is closed at expiry; a check that reads only the live tool list fails open after a
  restart. For the team guide: give a teammate's agents your browser only on purpose, and prefer a tool of the
  team's own (a team node's browser signed in to the team's accounts). Where it lives: `docs/access-control.md`
  (Sensitive tools), `docs/guides/browser.md`, `crates/fleetlayer-control/src/sensitive.rs`.
- **Recovery by invite can't be the root of trust for admin actions.** Letting whoever runs the directory (the control
  plane) issue "recovery" invites means it can attach a new passkey to any person, admins included, which defeats a
  rule like "the sign-in service's own admin list, and the control plane agrees". Solved (sc-9080): a passkey an
  invite adds to a known person or a listed admin is held (signs in, vouches for no admin action) until the operator
  approves it on the sign-in machine (`fleetlayer-signin passkeys approve`); approvals live in their own file, read
  on every check, because the running service rewrites `people.json`. Footgun for setups: list workload admins after
  they've joined, or approve their first passkey. Written: `docs/plugins/signin.md`, `docs/guides/openbao.md`,
  `docs/sso.md`, the sign-in skill; to write: a guide on recovering a lost admin passkey.
- **Hardware-held approver keys in a Kotlin Multiplatform phone app.** Three footguns found porting the iPhone app's
  Secure Enclave keys and adding Android's (sc-9048): an iOS test executable on the simulator has no keychain
  entitlement, so every `SecItem` call there fails with `errSecMissingEntitlement` (-34018) and only the app build
  can check keychain items; Android's `BiometricPrompt` (AndroidX) needs a `FragmentActivity`, so a Compose host on
  `ComponentActivity` must change base class; and a Custom Tab's redirect back to the app reaches the same activity
  (and closes the tab) only with `launchMode="singleTask"`, with "the person closed the tab" read as the app resuming
  without one. Whether a key really needs the person for every signature is checked at use, not trusted from when it
  was made: Android's `KeyInfo` says so, and on iOS a signature tried through a context that allows no prompt must
  fail. Where it lives: `apps/mobile/README.md`, `apps/mobile/shared/src/commonMain/.../app/ApproverKeys.kt`.
- **Telling people by Slack and email without telling them twice.** Two notifiers hearing the same `people` event
  each deliver it, so someone with both Slack and email set up hears of every share twice. Solved (sc-8618): each
  person chooses routes per kind (dashboard Access page, `PUT /v1/me/notifications`), events carry them (`routes`), and
  someone who never chose gets one route: the mail plugin holds the email for a minute and drops it if the Slack
  plugin published `people.delivered` with result `sent` for the same `eventId`. Footgun for setups: the mail plugin
  needs a rule for `channel:notices` as well as `channel:people`, or with no word from Slack it emails everyone who
  never chose. Emails carry nothing from the page (it may be private), so a page's title never reaches a mailbox.
  Written: `docs/plugins/mail.md` (Shares and mentions), `docs/guides/working-with-your-team.md`; to write: a guide on
  choosing how a team is told.
- **Grouping ~50 sessions by project, in herdr and everywhere else.** One flat list of agent tabs stops being
  scannable. Solved (sc-9141): each node's `projects:` maps folder patterns (and tab-name patterns, checked first: agents on a shared box often all start in one checkout, so folders alone can't tell their projects apart) to projects; the node sets every session's
  `meta.project` (first match, else `Other`), sends it to session managers whose role says `groups`, and keeps a
  person's pick (herdr's group menu, or `fleetlayer session project`) as their latest choice. Footguns: herdr tokens are
  one flat map per pane, so a folder rule re-applied on every change would overwrite the person's menu choice; the plugin
  tells a pick from its own write by comparing with what the node last sent. A stock herdr server forgets tokens when it
  restarts, so the node re-sends every five minutes. "Remove from group" can't be told from a server that lost its
  tokens, so it isn't kept; moving a session to Other is. Spell projects the same on every node. Where it lives:
  `docs/guides/project-groups.md`, `docs/protocol.md` (Project groups).
- **A phone on USB takes over the Mac's DNS.** With an iPhone plugged in over USB and Personal Hotspot available, macOS
  can put the phone's network above Wi-Fi in the service order, and its resolver (172.20.10.1) becomes the default.
  The home network's names then stop resolving even though Wi-Fi is still up. Connections already open keep working,
  so `fleetlayer status` looks healthy while new connections fail with "failed to lookup address information": a
  shared tool reached by a home hostname, `fleetlayer lease`, build hosts. `scutil --dns` shows it. The fix is to drag
  the iPhone USB service below Wi-Fi in System Settings › Network (the ⋯ menu, Set Service Order), or to unplug the
  phone. Where it lives: here, for the troubleshooting guide.
- **Pages that flash white in dark mode, and a bare "Continue" link.** A sign-in round trip has hops a redirect can't
  do (a `SameSite=Strict` cookie isn't sent on the issuer's cross-site redirect; `form-action 'self'` stops a form's
  redirect to the sign-in service), so a meta-refresh page stands in. Unstyled, it paints white with a link at the top
  left, even for half a second; so does any page whose stylesheet hasn't arrived and that doesn't declare
  `color-scheme`, and axum's plain-text rejections ("Missing request header") opened in a browser. Solved (sc-9172):
  every page's `<head>` starts with `color-scheme: light dark` and an inline background for both schemes; the hop is a
  styled pane whose manual button appears only after a CSS-delayed animation (no script); plain-text and empty error
  bodies become styled pages for navigations (`Sec-Fetch-Mode: navigate`, or `Accept: text/html` without fetch
  metadata), never for scripts. Footgun: a strict `style-src 'self'` blocks the inline styles: allow them by their
  sha256 hashes, and never add a hash to a policy that relies on `'unsafe-inline'` (a hash switches it off). A gateway
  that proxies other services restyles only its own answers, never its backends'. Where it lives:
  `crates/fleetlayer-web` (`HEAD`, `continue_page`, `style_errors`, `check_page` for tests); to write: a short guide
  on putting your own service behind Fleetlayer with pages that match.
- **Joining two planes when only one can be reached.** A laptop or a home plane behind NAT can't take connections,
  and opening a port or a tunnel on both sides is a chore people get wrong. Solved (stage 3 part A): the plane that
  joins always dials out and keeps the link up (backoff with jitter, a heartbeat that notices a dead link, a fresh
  handshake every hour), messages go both ways over it, and only the inviting plane needs `peer_address` (behind
  a Cloudflare tunnel or any TLS proxy). Written: `docs/connected-fleets.md` ("Set it up", "The link"); to write: the
  connected fleets guide with the inviting plane's tunnel setup (sc-9149).

## Keeping a laptop full of agents out of swap

Each Claude Code session holds a few hundred MB, and nothing stops agents starting more: a Mac with 48 sessions reached
17.5 of 18.4 GB swap, and everything on it crawled. Two footguns on the way to a fix. A Mac's swap total grows and
shrinks with what's in use, so "swap 95% used" is normal there and means nothing: judge it in GB, or against RAM.
And a cap that only the node checks can't say where else to go, because only the control plane sees the whole fleet;
it also has to cover every way a session appears (start, resume by ID, handoff, a subscription's start, a person's
resume from a page), which all pass through one function on the control plane. Solved by `capacity:` in node.yaml
(`max_sessions`, `max_swap`, `memory_pressure`), sent in the node's hello and checked by the control plane before a
start (`crates/fleetlayer-control/src/room.rs`, the shared rules in `crates/fleetlayer-protocol/src/room.rs`), plus a
`swap_used_gb` capacity watch on the alerts channel with a `note:` saying what to do. Where it lives:
`docs/guides/day-to-day.md` ("Keep a machine out of swap"), `docs/plugins/capacity.md` (Watches), the fleetlayer skill.
Written: `docs/guides/day-to-day.md`. **Then a third footgun** (sc-9355): swap in use lags. macOS frees swap only as
its pages are touched again, so after 11 sessions moved off a Mac it had 46% of memory free and still 16 GB in swap,
and `max_swap: 8G` kept refusing sessions long after the pressure was gone. Judge "full" by what hurts now: the
kernel's memory pressure, and the swap-out rate over the last minute (`pswpout` in `/proc/vmstat`, `Swapouts` in
`vm_stat`, both counted in pages: multiply by the page size, 16 KiB on Apple silicon). Solved by `max_swap_rate` and
the plugin's `swapOutRate` and `swap_out_mb_s` watch; `max_swap` stays for whoever wants it, documented as lagging.

## Building Rust on a Mac over SSH, from a Linux agent machine

A small agent VM can't build a big Rust workspace, and the person's Mac often has the cores and memory to spare. A build
script written for Linux build servers trips on a Mac at once: no `systemd-run` scope for a memory cap, no `taskset`
for pinning, no `docker --cgroup-parent`, and a build folder under `/opt` the SSH account can't (and shouldn't) write.
Solved in `scripts/on-dev` by an `os=macos` word on the `.dev-host` line (sc-9876): the copy goes under
`~/.local/state/fleetlayer-builds` (the one folder the Mac's build key may use, with `from=` and no pty or forwarding
in `authorized_keys`), cargo runs under `nice -n 10` with Homebrew's rsync and the person's rustup on PATH, and the
Docker commands are refused (a pool asks again without the Mac). The memory cap is replaced by the lease's admission,
which lets laptop builds in only on power with room. A cold `cargo check` of one crate took about four minutes. Watch
the disk: the first Mac used was 95% full. Where it lives: `docs/guides/shared-build-machines.md` (5), the script's
header.

## Emptying a machine of agents before it's paused

Pausing or deleting a rented machine with sessions on it loses their work in progress, and a session nobody told
keeps starting things there. Footguns: the machine must stop taking new sessions before its sessions are asked to
leave (or a subscription's start lands right behind them); the targets must be chosen together, or every session
picks the same emptiest node and overfills it; a session waiting on its person can't leave by itself, so "drained"
has to report who stayed rather than wait forever; and a drain the node itself checks is lost when it restarts, so
it's kept by the control plane. A node with no `capacity:` limits must still ask the control plane before a local
start, or a drained node keeps starting its own sessions. Solved (sc-9203) by `fleetlayer node drain` (the control
plane marks the node drained and spreads targets by room; the CLI asks each session to push and hand off), the
`node.full`, `node.idle` and `node.drain` events on the `capacity` channel for the session that runs the machines, and
a message to sessions refused for room once a node has room. Where it lives: `crates/fleetlayer-control/src/room.rs`,
`crates/fleetlayer-cli/src/drain.rs`, the fleetlayer skill. Written: `docs/guides/elastic-capacity.md`.
- **Letting another organisation's agents talk to yours without giving them your fleet.** The obvious wiring (one
  agent each side, messages relayed) makes the receiving agent a channel into everything it can reach: its node's
  browser, its secrets, the sessions it can message or start. Solved (sc-8088, part B): both admins pair the two agents
  on their own plane (neither takes the other's word), every message across arrives framed as outside data, the
  sender learns only "delivered" or "not delivered", and an agent open to a collaborator fleet can't start sessions,
  publish events or write to local sessions except through a local pair whose messages also arrive framed. The first
  version contained the agent by its exact name, which any other caller on its node (`-`, a session ID, a renamed tab)
  stepped around, and covered 3 of about 40 link methods: containment works only by node (the trust boundary), with
  a default-deny list of link methods for the whole node. Pairing an agent on a shared node, on one with shared tools,
  commands, delivered secrets or the plane signer, or one the policy lets reach other things is refused without a
  reason given: the front desk belongs on its own Unix user with its own node and a role that denies everything but
  messages. A peer's error text must never reach the local agent: map every answer to fixed words. Footguns: a tab name may contain `@`, so a
  peer named like a node would make `x@node@peer` ambiguous (peer names now can't take a node's name, and a node
  added later wins); a reply address must name the peer, or the agent's reply lands on a local session of the same
  name. Where it lives: `docs/connected-fleets.md` (Messages across); to write: the front-desk guide (a separate
  user, its node, its pairs, what it may do) in the connected fleets guide (sc-9149).

## Renting machines from a cloud without giving agents the cloud's token

A cloud token (Hetzner's, for one) is root on every server of the project: an agent that can read it can make,
read or delete anything. And a node made for a rented server needs a token of its own, so whatever makes the server
must be able to enrol nodes, which a stolen token would turn into a way to add nodes at will. Solved (sc-9206, step
1): the provisioner runs as a Unix user of its own with no agents (the control plane refuses one that has ever had a
session or loads a harness), and each node it makes cites an allowed, recorded call on its tool, under the policy's
`provisioners:` (name patterns per profile, a team that owns them, a cap). A server paused as a snapshot and resumed
joins with the key it had and proves it by opening a challenge sealed to that key, so it keeps its enrolment (and
anything sealed to it). Also: a join token sent over `ws://` goes only to a private address. Where it lives:
`docs/access-control.md` ("Provisioners"), `crates/fleetlayer-control/src/provision.rs`. The plugin (step 2 on)
and its setup: `docs/plugins/machines.md`. Footguns found building it, each handled there:
- The provider keeps the user data and shows it in its console, so nothing secret goes in cloud-init: the SSH host
  key in it is replaced by one the box makes, and the node's key and join token arrive over SSH, apart.
- A snapshot keeps the disk: the node's keys and token are wiped and the disk trimmed (`fstrim`) before it, swap is
  off and the journal in memory from the first boot, and a pause refuses while delivered secrets are left in files.
- A snapshot carries the box's host key, so it's only ever restored as the machine it came from (checked by label).
- `install: self` copies the provisioner's own release, so it works only when the box has the provisioner's
  platform: an arm box from an x86 provisioner needs `install: {tarball, sha256}`.
- A pause must never cut off an agent's work: the plugin drains the node first (`_fleetlayer.dev/node/drain`,
  grant `node.drain`, plus a rule giving it `close` on `machine:<provisioner>/*`), and undoes the drain after a
  resume, since the mark outlives the pause.
To write: a short "rent a build machine" walkthrough for one person on Hetzner, from token to first session.

## Letting strangers' agents reach one of yours, without an invite each

- **What it is:** you want anyone (a prospect, another team, an open-source contributor's fleet) to be able to reach an
  agent of yours from their own fleet, without exchanging invites and reading codes aloud with each of them, and
  without that agent becoming a way into the rest of your fleet.
- **How it was solved (sc-9183):** a public door (`fleetlayer-control peer guests open <door>`) and one link with the
  plane's ID in it. The other side runs `fleetlayer-control peer connect <link>`; both signers sign guest proofs in
  their own domain and record a short-lived guest entry, so a guest never counts as a confirmed peer. A guest reaches
  only the agents opened to its door, under tight caps, as outside data, for 48 hours. Footguns:
  expose `/join/` and `/v1/peer/guest` through the proxy as well as `/v1/peer`; set `trusted_proxies` behind a proxy
  or cloudflared, or every guest shares the proxy's address and its allowance; the signer must run as its own Unix
  user on its own node, with no sessions or harnesses, or the door is refused; throwaway planes are free to make, so
  the per-address and per-block allowances, the waiting list, the door's daily caps and a proof of work (18 bits by
  default) bound the work and your agents' turns, not who comes in; a guest whose interview goes quiet for an hour is
  declined; a removed guest stays out a day on the signer unless you `forget` it there.
- **Where the knowledge lives:** `docs/connected-fleets.md` ("Guests: a public door"), `docs/plane-identity.md`.

## Web pages that look right on every machine, and in CI screenshots

- **What it is:** a page whose CSS names the system's fonts (`system-ui`, `-apple-system`, `ui-monospace`, `Menlo`)
  looks fine on a Mac and renders in the default font on Linux, so a headless browser's screenshots in CI (and anyone
  on Linux) see a different, uglier page from the one you designed.
- **How it was solved:** the pages serve their own fonts. Every Fleetlayer web service serves Inter, Space Grotesk and
  JetBrains Mono at `/_/fonts/` from one shared layer, every stylesheet starts with the `@font-face` rules
  (`web/fonts.css`), policies allow `font-src 'self'`, and the page check each service's tests run fails a page that
  names a system font. CI needs no font packages or fontconfig aliases. For email, where web fonts mostly don't load,
  Inter comes first with the usual system fallback.
- **Where the knowledge lives:** `crates/fleetlayer-web` (`FONT_FACES`, `font_response`, `check_page`), AGENTS.md
  ("Browser pages").

## Agents polling CI use up the person's GitHub allowance

Every token acting as one person shares that person's 5,000 REST calls an hour, so agents watching CI with `gh run
watch` (every 3 seconds by default), `gh pr checks --watch` or loops over `gh run list`, plus a background worker on
the same token, empty it together, and every agent's `gh` fails until the hour turns (4 Dec 2026). The agents did it
because their shared instructions told them to always watch CI after a push. Solved (sc-9261): webhooks for every
organisation the agents push to, with pull request, review, comment, check suite and release events as well as
workflow runs; `fleetlayer subscribe ci --commit|--branch|--pr`; CircleCI's results on the same channel; the
instructions changed to "subscribe, never poll, check once after a long silence"; and a health problem when a
repository's pushes go unheard, so a missing webhook shows instead of agents waiting. Footguns: only one repository's
webhook existed, with only workflow runs, so everything else agents waited on had no delivery at all; a CircleCI
endpoint on its own channel never reached `subscribe ci --commit`; a subscription to a short sha matched nothing,
quietly; listing an organisation's webhooks needs the `admin:org_hook` scope, which an agent's `gh` sign-in usually
lacks. Where it lives: `docs/guides/github-rate-limit.md`, `docs/guides/ci-results.md`, the fleetlayer skill.

## A repository's own session drowning in CI messages

A session that looks after a whole repository (`fleetlayer subscribe ci --subject owner/repo`) heard every event of
it: each merge to main brought a workflow run per workflow plus GitHub Actions' check suite repeating them, four
messages for one merge, while what it wanted was issues, pull requests, reviews and failures (4 Dec 2026). Solved
(sc-9345): `--kind` and `--failures` on the subscription, kept with it and applied when the control plane picks an
event's subscribers (so a filtered-out event also doesn't count as heard, and the default branch's failures still go
to the fallback when nobody takes them); GitHub Actions' check suites and check runs are never delivered, since its
workflow runs are. Footguns: a run that's still going (`requested`, `in_progress`, sent with `--all-actions`) hasn't
failed, so `--failures` drops it; `cancelled` isn't a failure either (on the default branch it's usually a newer push
taking over). Where it lives: `crates/fleetlayer-control/src/db.rs` (`Subscription::wants`), `docs/guides/ci-results.md`,
`docs/events.md`, the fleetlayer skill.

Then a bot on a repository edited its own pull request comment on every build, and each edit came as a
`github.issue_comment`, with every push to an open pull request as a `github.pull_request` (`synchronize`): dozens of
messages an hour, so the coordinator dropped both kinds and lost people's comments too (4 Dec 2026). Solved
(sc-9351): `--actions` (only those GitHub actions; an event without one, and CI results, unaffected), `--skip-bots`
(the author or sender is of type Bot or its login ends in `[bot]`, marked as `bot` in the event's details) and
`--skip-author <login>`. Edits and `synchronize` weren't made opt-in by default: a branch's or a PR's own subscription
(`--branch`, `--pr`) may want them, and a filter that changes what existing subscriptions hear without asking would
surprise them, so the coordinator's recommended command names its actions instead. Footgun: `--skip-bots` also drops
Dependabot's pull requests; a project that triages them names the noisy bot with `--skip-author`. Where it lives:
the same files, and the recommended command in the fleetlayer skill and `docs/guides/ci-results.md`.

## A CircleCI repository failing the "nothing delivered" health check

`/healthz?strict` failed for hours with "nothing delivered for <repo> while agents waited on 4 commits in a row", and
the autodeploy rolled back a good commit for it (4 Dec 2026). The repository's CI is CircleCI, so GitHub never sends it
a workflow run: every `--commit` wait there ended with no run and counted as a miss, and only a workflow run cleared
the count, though its webhook delivered pull requests and check suites fine. Solved: a miss counts only for a
repository with a CI result in the last week (`db::had_ci_result`), and any delivery naming the repository clears it.
CircleCI's own webhook (sc-9323) will bring its results. Where it lives: `crates/fleetlayer-control/src/hooks.rs`
(`handle`, `expire_commit_subscriptions`), `docs/guides/github-rate-limit.md`.

## A commit's CI result that never reached its session

A session subscribed with `fleetlayer subscribe ci --commit` heard two other apps' check suites for its commit but
never the workflow run's "CI success", which was in the channel log; its subscription was gone (4 Dec 2026). The
result had come while the control plane restarted for a deploy, so its delivery failed, and the commit's last result
ended every subscription to it, delivered or not: no result and no "no result came" notice. Check suites weren't the
cause (they reach a commit's subscribers but never end them). Solved: a subscription the last result didn't reach stays,
and the deadline loop tries the result again each minute while the subscription's wait lasts (`hooks.rs`,
`retry_results`; `db::end_commit_subscriptions`). Footgun for whoever investigates: `fleetlayer events` without
`--peek` marks what it shows as read, so ask for `--peek` before anyone reads the evidence.

## Subscriptions left behind when sessions move machines

Eleven sessions were handed off to another machine in one day (4 Dec 2026), and every `--branch`, `--pr` and
`--commit` subscription stayed with the old `<tab>@<node>`, so CI, reviews and comments went to sessions that had
closed, and the new sessions heard nothing (or only through a watch). Solved (sc-9357): a handoff moves the old
session's subscriptions and live watches to the new session once it has started, under any name the old one went by
(tab, name, session ID), checked against the policy; any the new session may not hold stay and are named. Where it
lives: `crates/fleetlayer-control/src/handoffs.rs` (`move_listeners`), `docs/protocol.md` (Handoffs), the fleetlayer
skill. Handoffs before this change don't move anything: subscribe again from the new session.

## Telling a draft from Claude Code's grey suggestion before closing a session

An agent tidying up checked each tab for unsent text with a plain `herdr agent read` and kept two finished sessions
open (4 Dec 2026): plain text drops the styling, and Claude Code draws a suggestion on an empty prompt in dim text
(SGR 2), so it read exactly like something the person had typed. Solved (sc-9337): the node reads each Claude Code
session's screen with its styles (herdr's `--format ansi`, tmux's `capture-pane -e`) and keeps the result on the
session as `meta.input` (`empty`, `draft`, `suggestion`, `unknown`); `fleetlayer session close` refuses over a real
draft and names it, with `--discard-draft` to override. Footguns: Claude Code's hint while messages are queued is dim
too (a suggestion, not a draft); a dialog drawn over the box hides what's typed under it, so the last reading stands;
typed text can be coloured, and a `2` inside a colour code (`38;5;2`) isn't dim. Where it lives:
`crates/fleetlayer-node/src/input.rs` and `act.rs` (`input_state`, `no_draft`), `docs/guides/day-to-day.md`, the
fleetlayer skill.

## Screenshots of a Mac app's windows in CI, without a display or Touch ID

- **What it is:** a menu-bar-less Mac app (an approval prompt behind Touch ID) has no simulator to drive like an iPhone
  app, its window only opens for a real request fetched from a server, and its Touch ID view needs a sensor the CI
  runner doesn't have.
- **How it was solved:** a development-only `--snapshots <dir>` mode draws the app's own views from made-up requests
  in real offscreen-sized windows (light and dark through `window.appearance`), waits for them to lay out, and copies
  the window's frame view, title bar included, with `cacheDisplay(in:to:)` into a bitmap at twice the size. No
  screen-recording permission is needed, unlike `CGWindowListCreateImage` or `screencapture`. The models get a
  "still" initializer that never fetches or signs, and with no Touch ID prompt waiting the window shows its Approve
  button. Footguns: a SwiftUI `TimelineView` hands its views the real date, so a relative time ("2 minutes ago")
  changes every run unless the view reads the app's fixed clock; the date line depends on the time zone, so the job
  sets `TZ=UTC`; macOS draws differently between major versions, so the version goes in VisualCI's platform.
- **Where the knowledge lives:** `apps/approve/mac/Approve/Snapshots.swift`, `.github/workflows/approve.yml`.

## A rented server that can't reach a control plane on a laptop

- **What it is:** a cloud server's node has to link to the control plane, but a plane on a laptop or a home network
  has no address the internet can reach, and publishing it (a port forward, a public tunnel) exposes all of it.
- **How it was solved:** the machines plugin's `reach: tunnel`. The provisioner keeps `ssh -N -R` to each box,
  forwarding a fixed port on the box's loopback to a listener on its own loopback that passes on only `/v1/link` and
  `/v1/nodes/join` and drops forwarded-for headers. The box's sshd allows remote forwarding only to that port
  (`AllowTcpForwarding remote` with `PermitListen 127.0.0.1:47100`), set in its cloud-init. Footguns: `ssh -o
  ClearAllForwardings=yes`, sensible for every other command, silently cancels `-R` too, so the tunnel's command needs
  its own options; without `ExitOnForwardFailure=yes`, ssh stays connected with no forward when the box's port is still
  held by the last connection, and the tunnel looks up while carrying nothing; a box made before `reach` was set
  doesn't allow the forward, since its sshd settings came from its first boot. A path-filtering proxy in front of an HTTP server is a request-smuggling target:
  a refused WebSocket upgrade, a body's extra bytes, a bare LF or a second Host or Content-Length can each slip a
  second request past the filter. The listener allows an upgrade only as a bodiless GET with nothing after its head,
  sends on exactly one request's body, passes back only one answer and closes, and refuses control bytes and repeated
  framing headers. ssh run by a plugin also reads the user's own ssh config (a ProxyCommand, a shared ControlMaster)
  unless told `-F /dev/null`.
- **Where the knowledge lives:** `docs/plugins/machines.md` ("When the box can't reach your control plane"),
  `plugins/machines/src/tunnel.rs`.

## Screenshots of a Compose Multiplatform Android app without an emulator

- **What it is:** pictures of the Android app's screens for a gallery and visual review, in CI, without booting an
  emulator (slow, flaky, and it needs KVM on the runner).
- **How it was solved:** a Robolectric test in the Android host app (`src/test`) with `@GraphicsMode(NATIVE)` draws the
  real app with Android's own graphics code; Compose's test rule waits for words on the screen, and Roborazzi's
  `captureScreenRoboImage` saves the whole screen, popups and sheets included. Each screen opens from launch
  arguments (the demo's `-demo -frozen -place.tab 2`), since nobody taps. Four footguns:
  - Robolectric refuses Android SDK 35 and later on a Java 17 JDK ("Android SDK 36 requires Java 21"): pin
    `@Config(sdk = [34])` or run the tests on Java 21. The app can still compile against the newest SDK.
  - AndroidX's `ui-test-manifest` (which declares the activity Compose's test rule uses) pulls in AndroidX's own
    Compose beside Compose Multiplatform's artifacts: declare `androidx.activity.ComponentActivity` in a debug-only
    manifest instead.
  - Roborazzi saves nothing unless the `roborazzi.test.record` system property is true (its Gradle plugin sets it):
    set it on the test task.
  - Robolectric runs every test of a class in one process, so app state kept in a singleton (the app's `Started`)
    survives into the next picture: reset it before each one.
- **Where the knowledge lives:** `apps/mobile/androidApp/src/test/.../ScreenshotsTest.kt`, `apps/mobile/scripts/kmp.sh`,
  `.github/workflows/android-screenshots.yml`.
- **Screenshots of a service's own pages that stay the same pixel for pixel.** Give the service a `demo` subcommand
  that serves its real pages on loopback for made-up data, with no network and no real keys, and run a Playwright
  script against it in CI (`fleetlayer-ai-auth demo`, `fleetlayer-gateway demo`, `fleetlayer-signin demo`, shot by
  `scripts/screenshots/*.mjs`). Footguns:
  - Every "3 days left", "41 min ago" or "added 5 May" reads the wall clock: route them all through one `now()` that a
    `OnceLock` set by the demo pins (1 December 2026, the dashboard demo's moment), or every run differs.
  - A page that needs passkeys can't be seeded by hand: make throwaway public-only passkeys once with a software
    authenticator (webauthn-rs's `SoftPasskey`) and keep them as a JSON fixture; nothing can sign in with them.
  - A page that asks another service (the sign-in service asks the control plane) needs a stand-in for it inside the
    demo, health check included, or the service's own `/healthz` fails and CI waits on it for nothing.
  - A service that routes by `Host` (the status page answers on `fleetlayer.localhost`) needs that header on CI's
    `curl` health wait; Chromium itself resolves every `*.localhost` name to loopback, so the script needs no hosts file.
  - `scripts/on-dev` runs cargo with `-q`, so a check that passes prints nothing; and a binary fetched back from a
    pool of build hosts may be an old one from another host, so take the newest.
  - A site that reads VisualCI's gallery at build time shows only approved shots, but a rebuild triggered by the
    screenshots workflow runs before anyone approves them: rebuild once more after approving.
  - With `workflow_run` triggers and `concurrency: cancel-in-progress`, put the concurrency on the job, below its `if`:
    at the workflow's level a run that will be skipped (its upstream was cancelled) still cancels the build in progress.
  Where it lives: each crate's `demo.rs`, `scripts/screenshots/`, `.github/workflows/screenshots.yml`, `visualci.yml`.

## Rented machines left running when nobody uses them

- **What it is:** a forgotten cloud box bills every hour until its lifetime ends. Pausing on idleness saves that, but
  a naive idle pause wastes the hour already paid for and can pull a box out from under work that's about to start.
- **How it was solved:** the machines plugin's `idle: { pause_after: node.idle }` acts on the control plane's
  `node.idle` events (the one definition of idle), never on its own guess, and starts the pause ten minutes before the
  server's next billed hour, cancelled if the node turns busy first. Footguns: `node.idle` only comes from nodes whose
  `node.yaml` sets `capacity.idle_after` (the settings check refuses an idle profile whose template lacks it); the
  plugin needs the `event.subscribe` grant, and missed events are fetched when it starts.
- **Rented boxes that take builds through leases:** a box that's gone must never be handed a build, and a box mustn't
  be paused under one. The machines plugin's `lease:` marks each machine's kind up when it's ready and down before
  its pause (checking afterwards that nothing holds it, so a lease that started in between still stops the pause),
  and down when it's destroyed. Footgun: the plugin marks kinds through the leases tool as its node as a whole
  (`-@<provisioner>`), and an authority on another node can't ask the person about that caller, so the policy needs
  an allow rule for `service:leases/kind/<kind>`.
- **Starting rented boxes for waiting builds:** a start spends money unattended, so the machines plugin's `wake:` is
  off unless a profile asks, waits for a request to have waited a while (one short wait doesn't start a box), backs
  off after a failed start, and makes each start a call to its own tool so the policy decides and the control plane
  audits it. Footgun: any node can publish on a shared channel like `capacity`, a rented box included, so a plugin
  that acts on events (and spends money on them) checks each delivery's `source` (set by the control plane: `fleetlayer
  capacity`, `<plugin> on <node>`), in live deliveries and missed ones alike, never the event's own body. Footgun: the plane cites `wake/<profile>` only for a node that has never joined, so a paused machine is
  woken through its `resume/<name>` call instead, and the policy needs a rule for each.
- **Where the knowledge lives:** `docs/plugins/machines.md` ("Idle machines", "Machines as lease kinds"),
  `docs/guides/elastic-capacity.md`.

- **Where the knowledge lives:** `docs/plugins/machines.md` ("Idle machines"), `docs/guides/elastic-capacity.md`.

## An agent that talks to strangers: locking down its Claude Code session

- **What it is:** an agent that reads text from people or agents outside your fleet (a public intake desk, a guest
  door's interviewer) must not be steerable into reading your other sessions or using tools. Claude Code loads a lot by
  default: the node's own harness arguments (bypass, on a trusting fleet), the folder's `.claude/settings.json` hooks
  and `CLAUDE.md` once the folder is trusted, `~/.claude/CLAUDE.md` with the fleet's instructions, user and plugin MCP
  servers, skills and slash commands, auto memory, and its own tools (SendMessage among them).
- **How it was solved (sc-9183):** a node with `role: interviewer` builds the interview's arguments itself:
  `--bare` (no hooks, plugins, auto memory or CLAUDE.md discovery, and an API key only, so it can't run on the
  fleet's Claude accounts), `--tools ""`, `--strict-mcp-config` with only Fleetlayer's server, `--setting-sources ""`
  and its own `--settings`, `--disable-slash-commands`, and `--allowedTools` for the two tools it has (without that,
  every call waits on a permission prompt). The folder is empty and never marked trusted, and the node refuses to start
  one while the fleet's instructions sit in its home. Its MCP server offers only those tools, and the control plane
  refuses the node everything else.
- **Where the knowledge lives:** `docs/protocol.md` (starting a session), `docs/connected-fleets.md`, and
  `crates/fleetlayer-node/src/start.rs` (`interviewer_args`).
- **Footgun:** bare mode reads only `ANTHROPIC_API_KEY` or an `apiKeyHelper` from the settings it's given, never the
  fleet's sign-ins: without one, the session starts and sits at "Not logged in". An environment variable depends on how
  the session manager starts agents, so the node passes `apiKeyHelper: cat ~/.config/fleetlayer/interviewer-api-key`
  in its own settings and refuses to start an interview while that file is missing or empty. Give it a key with a
  spending limit, never one of the fleet's.

## Deploying the control plane often, without breaking agents' work (sc-9348)

- **What happened:** a fleet that deploys every green commit restarts its control plane many times a day. Each
  restart refused shared command runs and tool opens for a minute or two: the node failed a check at once when it
  wasn't linked, or when the link closed before the answer, and a node whose tries had backed off to half a minute
  came back long after the control plane did. An agent's worker run failed on a command that takes milliseconds.
- **How it's solved:** the node's checks and opens wait up to two minutes for the link and ask again (`Link::
  ask_through_restart`), failing closed after that; the node relinks within 3 seconds for two minutes after a working
  link closes; `fleetlayer run` opens a run again when its stream ended before the command started; a run whose caller
  left while it was checked never starts. Docs: link.md ("Through a restart, nothing fails at once").
- **For the guide (deploying and upgrading):** the control plane stops cleanly in about 5 seconds on SIGTERM; most of
  a deploy's downtime is the deployer's own steps (the backup, pulling the image, the health check). Pull the new
  image and take the backup before stopping the old process, keep the restart under two minutes, and calls made
  meanwhile just wait. A call already in flight through a shared tool still fails with "try again", since it may have
  done its work.

## Every client rides through a control-plane restart, not only shared tools (sc-9875)

- **What happened:** two routine control-plane restarts of about 12 seconds each (a rollout, then a config change
  that restarted it again) failed about 20 sessions' `fleetlayer subscribe ci` and lease calls on one machine, and a
  product team reported a five-minute outage. sc-9348 had made shared tools and commands wait out a restart, but
  every other call still failed at once while the node wasn't linked, and the lease CLI gave up after 7 seconds.
- **How it's solved:** the node waits up to 45 seconds for its link on every call made for a command or an MCP tool
  (`Link::peer_or_wait`), asks again over the new link what's safe to repeat (`Link::ask_again`), and says "the control
  plane is unreachable" in words past that; the CLI waits 90 seconds for the node; the lease CLI keeps trying for a
  minute. An end-to-end test stops the control plane while a subscribe and a lease call are waiting.
- **For the guide (deploying and upgrading):** deploy a config change in the same rollout as the binary, so the
  control plane restarts once, not twice; and keep each restart well under 45 seconds.

## A tmux server started by a service dies with it (sc-9353)

A program a systemd service starts, daemon or not, stays in
the service's cgroup, and systemd's default `KillMode=control-group` ends the whole cgroup when the service stops. So
the tmux server that Fleetlayer's tmux plugin started (its first `new-session`) died at every restart of
`fleetlayer-node.service`: each deploy ended every agent session on the box. `KillMode=process` looks like the fix
but orphans the node's plugins on every stop. Solved (sc-9353): the plugin starts the server with `systemd-run --user
--scope` when it runs in a user service, and its status names the problem when the server shares the node's cgroup;
the agent boxes also run the server from a user unit of its own (`fleetlayer-tmux.service`, socket `fleetlayer`).
Anything else a node or a plugin starts to outlive it needs the same. macOS's launchd doesn't do this to a
daemonised process. Where it lives: `plugins/tmux/src/tmux.rs` (`open`, `scope_command`, `shared_cgroup_problem`),
`docs/plugins/tmux.md` ("Sessions outlive the node").

## Letting a person promote a guest from their phone, without trusting the control plane (sc-9359)

- **What it is:** promoting a guest plane to collaborator is a grant, so only the plane signer (its own Unix user) may
  make it. Asking the person to get a shell as that user for every promotion is the friction; letting the control
  plane decide would let a taken-over control plane promote anyone.
- **How it was solved:** the signer issues a one-time challenge with a text built only from its own records, the
  control plane files it as a strong approval, and the signer checks the device's P-256 signature over exactly that
  text itself. Allowed device keys are pinned in the signer's node.yaml by ID and fingerprint (`fleetlayer-plane-signer
  approvers add` prints the entry; nothing rewrites node.yaml, so its comments stay). The sign-in service is consulted
  only to revoke. The text carries a read-back code both planes compute from the join transcript, so the person can
  check with the guest's operator that it's the right guest: each control plane works the code out from the join
  transcript it keeps, so the operator reads it off their own Guests page or `peer list` (sc-9375). Footguns: the signer's role needs egress to the sign-in
  service where egress is enforced; a private sign-in service needs `ca_file`; the node must restart to read a new key.
- **Where it lives now:** `plugins/plane-signer/src/promote.rs`, `crates/fleetlayer-control/src/promotions.rs`,
  `docs/connected-fleets.md` (Promoting a guest), `docs/plane-identity.md`.

## A resumed Claude Code session reopens on a stale usage-limit menu (sc-9372)

- **What it is:** when a Claude Code turn hits the account's weekly (or session) limit, it shows a menu: "Stop and wait
  for limit to reset" or "Wait here, then continue automatically at …". The menu is part of the conversation's last
  turn, so resuming the session days later, or after moving it to an account with room, opens on the same menu. herdr
  then reports the start as stopped at a prompt, and nothing takes a message until someone presses a key in the tab.
- **How it was solved:** the herdr plugin recognises the menu when a start stops there, picks "Stop and wait" (which
  waits for nothing: it only takes the menu down) and counts the start as made once the agent takes input. The node
  reads the menu as a question with the limit as its warning, so a session that really is at its limit shows why and
  can be answered from anywhere. Moving sessions off a full account stays the account rotator's job.
- **Where it lives now:** `plugins/herdr/src/herdr.rs` (`limit_menu`, `past_limit_menu`),
  `crates/fleetlayer-node/src/act.rs` (`read_limit_menu`), `docs/harnesses.md`.

## A script's lease that was never held: `acquire --wait | tail -1 | jq .id`

- **What it is:** with `--wait --json`, `fleetlayer lease acquire` prints a first line as soon as the request is in
  line (`"phase":"waiting"`), and the held lease only once it starts. A script that pipes it through
  `tail -1 | jq .id` gets the pipe's status, which is jq's. So when `acquire` fails after its first line (here: the
  control plane restarted and the authority's node hadn't linked again, an error `--wait` didn't yet retry), the
  script carries on with the ID of a request still in line, believing it holds a one-slot merge lock while someone
  else does.
- **How it was solved:** `--wait` now retries "node … is offline" like the other restart errors. The skill's example
  checks `acquire`'s exit status and that the last line's `phase` is `held`.
- **Where it lives now:** `crates/fleetlayer-cli/src/lease.rs` (`transient`), `plugins/leases/skill/SKILL.md`.

## Publishing an Android app on Google Play from the command line

- **What it is:** a Play Console first release has a dozen declarations, some easy to miss (financial features sits
  apart from the rest), and a few traps: the reviewer's sign-in instructions take 500 characters at most, the content
  rating's Next stays greyed out until you Save, screenshots must be exactly 9:16, several uploaded at once can leave
  some unattached, and an app that shows what AI agents write answers yes to "online content". Signing is its own
  question: where the key lives, and keeping it off a shared build server.
- **How it was solved:** the build server builds an unsigned bundle (`scripts/on-dev kmp release`), and the Mac signs
  it with an upload key from 1Password (`scripts/android-release`); Play App Signing holds the real key. Release builds
  report crashes as `emulator` from an emulator, so trying the signed build doesn't look like a user's crash.
- **Where it lives now:** `docs/guides/phone-app.md` ("Google Play"), `scripts/android-release`.

- **The 1Password Terraform provider fails with parallel reads on a service account.** The onepassword provider, signed
  in with a service account token, got 500s from 1Password (`failed to auth.SRPVerifyWithHeaders`) when it read several
  items at once; `-parallelism=1` fixed it (found on a DocSpring infrastructure session, 5 Dec 2026). Now in
  `docs/plugins/1password.md`, under Using the items.

## Putting a demo of a signed-in app on the internet

- **What it is:** a public demo of an app that normally sits behind sign-in (the dashboard) has footguns that a
  local demo hides. Any notice the page shows from its address (`?msg=…`) becomes a way for a stranger to put their
  own text on your domain and send the link around. Any state the app keeps per "viewer" is shared by every visitor
  when there's no sign-in (one invite counter for everyone, one flash code everyone sees). And a container with no
  rate limit takes whatever the internet sends.
- **How it was solved:** `demo --public` binds each notice to the visitor with a keyed hash of the notice and a
  visitor cookie (a session cookie in the real app), skips the per-viewer state in the demo, limits requests per
  address (from `CF-Connecting-IP`, which only Cloudflare can set when the origin is reachable only through its
  tunnel), and runs with no egress at all (a default-deny NetworkPolicy) on a read-only root filesystem. The uptime
  check looks for the demo's banner, so it fails if the wrong mode is running.
- **Where it lives now:** `docs/dashboard.md` ("Try it"), `deploy/Dockerfile.demo`, `.github/workflows/demo.yml`.

## Signing releases and images so a cluster can refuse anything CI didn't build

- **What it is:** a checksum file only catches damaged downloads, since it comes from the same place as the tarball. To
  let installers, nodes and a cluster's admission policy refuse anything the project's CI didn't build, every artifact
  needs a signature tied to the workflow that built it, without a long-lived signing key to steal.
- **How it was solved:** cosign keyless (Sigstore) in GitHub Actions: `cosign sign-blob --bundle` over `SHA256SUMS`,
  `cosign sign --recursive` on each multi-arch image digest (index and every platform), and
  `actions/attest-build-provenance` (`push-to-registry: true` for images). Footguns met on the way:
  - In a reusable workflow (`workflow_call`), the certificate names the **called** workflow (`images.yml@refs/tags/…`),
    not the caller; a run by hand from main names `@refs/heads/main`. A verify policy must allow exactly those refs.
  - `gh attestation verify --repo` alone accepts any workflow in the repo; add `--signer-workflow` and `--source-ref` to
    pin which one, and at which tag.
  - Build images from the release's own tarballs (checked against `SHA256SUMS` and their attestation first), not a
    second compile, so the binaries in the image are byte for byte the released ones.
  - Deploy by digest, never by tag: an admission policy checks the signature on the digest the pod names.
  - A new GitHub Container Registry package can start private even from a public repo; check it pulls anonymously
    after the first push.
  - An installer that checks signatures must require one for every release after the first signed one: if a missing
    signature file only downgrades to checksum-only, whoever can swap the checksums can also delete the signature.
  - Bind image signatures to the release (`cosign sign -a release=<tag>`, verified with `-a`): a signature names the
    workflow and ref, not which release an image belongs to, so an image built by hand from main for an old release
    could otherwise pass for a new one.
  - Pin every action in a job holding `id-token: write` to a commit SHA: a moved tag could sign as your workflow.
  - A self-updating program that checks the signature (the node's `update.verify_signature`) must check it before
    downloading or unpacking anything, so a refusal leaves the install as it was, and must say so where someone
    looks (the heartbeat), not only in a log. Look for cosign as an executable file on PATH and the usual install
    folders (a service's PATH is short, and an empty or half-downloaded `cosign` earlier on PATH mustn't hide a
    working one), and look again each round so installing it clears the alert.
  - A machine that follows a branch by its own means (a CI artifact every few minutes) must turn the release
    self-update off (`update: {mode: notify}`), or the first release installs itself over the branch's build.
- **Where it lives now:** `docs/releasing.md` ("Container images", "Check a release", "Install only signed releases"),
  `.github/workflows/images.yml`, `.github/workflows/release.yml`, `scripts/release/verify`, `install.sh`,
  `crates/fleetlayer-node/src/update.rs`.

## Push notifications for a self-hosted app, without the server holding Apple's or Google's keys (sc-9545)

- **What it is:** Apple delivers pushes to an App Store app only when they're signed with its developer's key, and
  Google likewise for a Play app, so every self-hosted server would need the app maker's keys, or nobody gets pushes.
  The notification text (a blocked session's command, an approval) is private, and Apple and Google shouldn't read it.
- **How it was solved:** one relay (`fleetlayer-push`) holds the keys and nothing else. A phone registers its push token
  there for an unguessable handle (only its hash is kept) and gives the handle, with an age post-quantum recipient
  whose identity never leaves the phone, to its own control plane. The plane seals each notification to it; the phone
  opens it (an iOS notification service extension, an Android data message) and shows the real text. There are no
  sender accounts: the handle is the permission, and it can only send that one phone sealed pushes. Footguns:
  - A sealed push must fit Apple's 4096 bytes: an age file to one `mlkem768x25519` recipient is about 1.6 KB before
    the payload, so the plaintext is capped at 900 bytes and the base64 at 3600 characters.
  - Development-signed builds (Xcode, `devicectl`) get sandbox push tokens: the phone says which by reading
    `aps-environment` in `embedded.mobileprovision` (missing means App Store or TestFlight, so production).
  - CryptoKit's X-Wing HPKE, which opens age's post-quantum recipient, needs iOS 26; older iPhones get no pushes.
  - Rust's `age` crate (0.13) has `age::pq` built in; no extra crate is needed to seal.
  - The relay's uptime check sends a real silent push (APNs background, FCM `validate_only`): a health endpoint alone
    doesn't notice an expired key.
  - Its `/healthz` judges from the last hour's real sends: an APNs 403 or a Firebase 401/403 means the relay's own key
    or account is refused (unhealthy until a send gets through), while BadDeviceToken, Unregistered, a phone's own 429
    or SENDER_ID_MISMATCH are one phone's problem. reqwest's errors include the URL, and APNs puts the device token in
    the path, so log and return `e.without_url()`.
- **Where it lives now:** `crates/fleetlayer-push`, `crates/fleetlayer-control/src/push.rs`; `docs/push-relay.md`.

## Keeping the last word on a plane someone else runs

- **What it is:** when someone else runs your control plane (a host, a company's ops team), they can reach everything
  on its machines, its signer included. You still want only your own devices to decide who administers it, and a way
  back in when every device is lost, without trusting them with it.
- **How it was solved (sc-9491):** the plane's root, a chain of versions listing admin device keys and the recovery
  key's hash, each signed on a person's device (the apps' Secure Enclave key, or the CLI's passphrase-sealed key) and
  only stored by the control plane, which checks each version extends the chain. Version 1 takes a one-time setup code
  from the admin token; the recovery kit (`FLR1-…`, with a check so typos are caught) replaces every admin and itself.
  Footguns: make the root yourself in a terminal, never through an agent; check the plane ID `init` shows against the
  one your operator gave you; a root that already exists when you run `init` means someone used the code first; keep
  the kit out of any vault an agent's token reads; a proxy that routes by path must pass
  `/.well-known/fleetlayer-plane-root` (on Nathan's fleet it went to the sign-in page, a 303 to `/_/login`, while
  `/.well-known/fleetlayer-plane` beside it worked: check both with curl after setting up the proxy).
  The phone app (sc-9574) does the same from Settings, then Plane root, with its Secure Enclave or Keystore key. Its
  footguns: a phone keeps the recovery key only in memory, so the kit is shown once and the app asks before it's
  closed; a lost answer keeps the kit and the new key, and the next look settles whether the plane took the version;
  the code's last character carries only padding bits in base32, so a typo test must change another one.
- **Where the knowledge lives:** `docs/plane-root.md`, `crates/fleetlayer-plane/src/root.rs`,
  `apps/mobile/core/Sources/FleetlayerCore/PlaneRoot.swift`, `apps/mobile/shared/.../core/PlaneRoot.kt` and
  `app/PlaneRoots.kt`.

## Payloads a hosted plane can store but not read: envelopes sealed to each reader's key

- **What it is:** a guide to sealed envelopes: why each reader needs a sealing key apart from its signing key (a
  Secure Enclave can't hold ML-KEM), how a binding ties the two so a plane can't slip its own key in, and what
  rotation does and doesn't protect (no forward secrecy: a reader that left still opens what it kept).
- **How it was solved:** age's hybrid post-quantum recipient, one stanza per reader, inside a signed letter whose
  readers' list is signed too; bindings published to `/v1/seal-keys` and checked against the plane root. Footguns: an
  old device key file has no sealing key (`fleetlayer plane root seal-key` adds one); if publishing fails after `init`, run
  `fleetlayer plane root seal-key`; an envelope is about 1.1 KB per reader, so large bodies to many readers want MLS.
- **Sealed summaries** (`sealed_summaries: true` in control.yaml) are the first use. Footguns: search and mentions
  on the plane stop matching sealed text; other nodes read a node's summaries only once its keys are anchored at the
  sign-in service (without one, each node reads only its own); once a node has seen it on, it keeps sealing until a
  person deletes `~/.local/state/fleetlayer/sealed-summaries` there; a node on an older release keeps sending
  readable summaries, which the plane drops.
- **Where the knowledge lives:** `docs/envelopes.md`, `crates/fleetlayer-plane/src/envelope.rs`,
  `apps/mobile/core/Sources/FleetlayerCore/Envelope.swift`.
  Sealed summaries: `crates/fleetlayer-node/src/sealed.rs`, `docs/plugins/summaries.md`.
- **Sealed session names** (`sealed_names: true` in control.yaml): the plane routes a message by node and asks the
  target node to resolve the sealed name, so names never have to be readable on a hosted plane. Footguns: a bare name
  (no `@<node>`) only reaches sessions on the sender's own node, since the plane can't search names any more; a node
  whose keys aren't anchored can't be sent to by name; a node's refusals must name nothing (the plane relays them),
  and resolving must come after the checks a sender would meet anyway, or asking becomes a way to probe names; a
  connected fleet's sessions can't be reached by sealed address yet; once on, a node keeps sealing until
  `~/.local/state/fleetlayer/sealed-names` is deleted; senders go as their session IDs, so anything the far side shows
  a person (a shared browser's tab group) needs the tab sealed to it beside the ID (sc-10037), and any marks the plane adds to a sender's label must come after the label, where the
  receiving node keeps them when it puts the sealed label back. Knowledge: `docs/envelopes.md#sealed-session-names`,
  `crates/fleetlayer-node/src/sealed_names.rs`, `crates/fleetlayer-control/src/route.rs` (`resolve_sealed`).

## An audit log a host can't quietly rewrite: a Merkle tree, checkpoints and somewhere else to keep them

- **What it is:** an HMAC chain proves nothing to anyone but the holder of its key, and the host holds it. A Merkle
  tree (RFC 6962 hashing) with signed checkpoints proves more: every later tree must contain an earlier checkpoint's
  tree unchanged, and anyone can check that from hashes alone.
- **Footguns:**
  - An inclusion proof doesn't bind the tree's size: the same proof can verify for another size whose path has the
    same shape. The signed checkpoint binds size and root, so always check a proof against a checkpoint you've
    verified, never a bare root and a size someone handed you.
  - The newest entries can still vanish unless a checkpoint covering them is kept outside the host. Publish the
    checkpoint and tiles somewhere else (another disk, write-once storage), and never let the host overwrite a
    published checkpoint with one for a smaller tree: that file is the evidence.
  - Tiles are hashes only; entry bundles carry the entries themselves. Publish those only once they're sealed to an
    auditor's key.
  - A log that signs everything itself still decides what happened. Have each actor sign its own statement, carry it
    in the entry byte for byte, and give it back a receipt it checks and keeps: then dropping or rewriting its entry
    contradicts something outside the host. The actor must pin the log's key the first time it sees it, and burn a
    sequence number once it has signed under it, even when the receipt fails, so it never signs two statements with
    one number.
  - Every key a component pins on the other side must move with it. Moving a node without its sign key made the
    control plane refuse it as a different node; the move's end-to-end test caught it.
  - Signing every action and waiting for its receipt doesn't scale to tool calls (a browser agent makes dozens a
    minute, and the log limits statements per node). Wait only for the rare actions that hand something over
    (secrets, passwords, handoffs); journal the frequent ones locally and sign them in batches, keeping a batch until
    it has a receipt. Never put a secret's value, or a hash of it, in a statement: a weak secret can be guessed from
    its hash.
  - Receipts alone don't stop a split view: the host can show each actor a tree of its own. Witnesses that cosign only
    consistent extensions close it, but only if the actor checks the cosignatures with witness keys from its own
    config (never ones the host sends) and treats a receipt no cosigned tree covers after a while as a problem. With a
    quorum above one, ask the host for the largest tree carrying that many cosignatures, not the largest anyone
    cosigned: witnesses can settle on different sizes, and the largest may never reach the quorum.
  - Don't build a test vector by pairing a published key with a published signature from a different test: the
    transparency-dev timestamp vector isn't signed by its example key. Make the vector with the reference library.
  - A witness answers 409 with the size it last cosigned when the host's idea of it is stale (a restored database):
    resubmit with a proof from that size, and treat a size larger than the log as evidence, not something to retry.
- **How it was solved:** the standard formats (C2SP signed-note, tlog-checkpoint, tlog-tiles, tlog-witness and
  tlog-cosignature), so public witnesses can cosign the checkpoints and existing tools can read the tiles. The
  signed-note specification's example key and signature, a cosignature made with transparency-dev's Go library, and
  the RFC 6962 test vectors are the first tests.
- **Where it lives now:** `crates/fleetlayer-tlog`, `crates/fleetlayer-control/src/audit.rs` and
  `node_statements.rs`, `crates/fleetlayer-node/src/audit.rs`; `docs/access-control.md` ("The audit log", "Statements
  nodes sign", "Witnesses").

## Replacing a program's files in place without ever running a mix of two versions

- **What it is:** a self-updater that copies and renames each new binary over the live one in turn leaves a mix of two
  releases when a copy fails part-way (a full disk) or the process dies. After a restart, the new main binary thinks
  it's current and never repairs the rest.
- **How it was solved:** two phases with a journal. First stage every file beside the live one under a temporary name
  (the step that needs space and can fail; on failure remove the staged files, and nothing live has changed). Then
  write a journal naming the release, rename everything into place (renames on one disk need no space), write the
  version file, and remove the journal. Each rename skips a staged file that's already gone, so committing twice is
  safe, and a process that starts and finds the journal finishes the commit, then restarts.
- **Where it lives now:** `crates/fleetlayer-node/src/update.rs` (`activate`, `recover`), `docs/guides/node-services.md`
  (Updates).

## Syncing plain folders with Lockbook: what its core gets wrong for agents

- **What it is:** Lockbook (Unlicense, end-to-end encrypted Markdown sync) is a good basis for syncing folders agents
  write to all day, but a plain-files layer on top of its unmodified core hits five problems. Two devices rewriting the
  same line of a Markdown file merge silently into one garbled line, with no sign of a conflict. Its change events
  don't mention a remote edit to a document the device hasn't downloaded, so a folder watcher misses it. A new file is
  visible to other devices before its content is uploaded (metadata and content go up in separate requests). And every
  synced file is kept twice per device: the plain file and the core's encrypted copy. Each new file also costs about
  13 ms, growing with the folder: every create and every write is its own transaction that checks the whole tree,
  decrypting every name, so a checkout of thousands of files takes minutes to reach the core.
- **How it was solved:** Fleetlayer forks the core (`crates/fleetlayer-sync`, with its in-process server and test
  helpers) and fixes them inside it. Text merges check first whether both sides changed the same lines, and keep
  both versions (the second as "name copy.md") when they did; two appends at the same place still merge. Where the copy
  can't go (a device that may write a shared document but not its folder), Lockbook dropped the second version: the
  fork keeps both in the document, between conflict markers. Sync announces every document whose content changed on
  the server. A new file's content goes up in the same request as its metadata (`upsert-file-metadata-v3`), so the
  server never shows one without the other. And a device can turn off `keep_synced_documents`, so the core keeps only
  documents it hasn't pushed and fetches a merge base from the server when it needs one. `write_files` takes a burst
  of paths and contents as one transaction with one check of the tree, all or nothing. For stock Lockbook on its
  own, the same-line garbling remains: a BYO guide should say so.
- **Where it lives now:** `crates/fleetlayer-sync` (the changes are marked "Fleetlayer"), its tests in
  `tests/integration/fleetlayer_fixes_tests.rs`; the fork's notices in `NOTICE`.

## Running many SQLite control planes on Kubernetes with Litestream

- **What it is:** a pod per tenant with a local volume and Litestream streaming to a bucket looks simple, and has a
  handful of traps. Two pods writing to one replica path corrupt it, so moves and failovers need a lease (a generation
  number committed before anything changes, a path per generation). Litestream 0.5 dropped age encryption: encrypt
  with SSE-C, which S3 servers accept only over HTTPS. Litestream expands `$VARS` in its config by default, so a
  config built from tenant data needs `-no-expand-env`. A native sidecar (an init container with
  `restartPolicy: Always`) starts before the app and stops after it, so the last writes reach the bucket. A
  ValidatingAdmissionPolicy can pin pods to exact templates, but every field that changes what a container reads has
  to be refused too: `terminationMessagePath` can point at a secret's file and send it to the pod's status, and
  `subPath`, secret items, exec probes and `envFrom` all bypass a list of approved mounts. A deployment's default
  five-minute not-ready toleration keeps a failover controller on a dead node that long. Images imported into k3s
  with `ctr images import` have no repo digest until they're also tagged by digest, so a pod naming one by digest
  tries to pull it. A cluster's `resources: ["*/*"]` in a policy's match rules can't be mixed with other resources,
  and `request.subResource` must be checked with `has()`.
- **How it was solved:** `fleetlayer-cells` (generations as the writer lease, a restore step that refuses to start
  empty after the first start, two admission policies, RBAC that gives the manager no Secret or namespace rights), with
  a policy test against a real API server and an end-to-end test on two-node k3s with SeaweedFS over TLS.
- **Where it lives now:** `docs/cells.md`, `crates/fleetlayer-cells`, `scripts/cells-policy-test`, `scripts/cells-e2e`.

## Building one crate of the workspace alone can fail where the workspace builds

- **What it is:** Cargo unifies features across a workspace build, so a crate that uses a feature it doesn't ask for
  (the control plane used `age::x25519`, behind age's `legacy` feature, which another crate turned on) builds with
  `cargo build --workspace` and fails with `cargo build -p` or as a dependency of a new crate.
- **How it was solved:** the control plane asks for the feature itself. `cargo build -p <crate>` for each crate (or
  `cargo hack`) finds these.
- **Where it lives now:** `crates/fleetlayer-control/Cargo.toml`.

## Typing a password into a page for an agent that mustn't see it

- **What it is:** an agent driving the person's browser needs to sign in somewhere, and the person doesn't want the
  password in the agent's context, its transcript or on its machine.
- **Footguns:**
  - The page's own scripts can lie about where they are: an origin read in the page's world (`location` is safe, but
    everything around it, `String`, `JSON`, the function's own result, can be tampered with) isn't proof. Read the
    origin and type the value from an isolated world (CDP `Page.addScriptToEvaluateOnNewDocument` with `worldName`,
    then `Runtime.evaluate` with that context's id), where the page's prototypes and globals aren't shared.
  - Setting `input.value` from the page's world misses frameworks: React keeps its own `value` property on the
    element. Call `HTMLInputElement.prototype`'s own setter and dispatch `input` and `change`; from an isolated world
    the element's main-world properties aren't even visible, so that's the only setter there is.
  - Headless Chrome's page never has the focus (`document.hasFocus()` is false), so a check on it fails in tests;
    a debugged tab needs `Emulation.setFocusEmulationEnabled` for the same reason.
  - Playwright's evaluate answers echo the code it ran: anything secret in the function text (even sealed) shows up in
    the reply, so keep those replies away from the agent, and never put the value there in the clear.
  - An agent that can run JavaScript in the page (`browser_evaluate`) can read the filled field. Redaction catches the
    plain value only; deny the evaluate tool for agents you wouldn't trust with the password.
  - 1Password service accounts can read an item's websites (`op item get --format json`, `urls[].href`): match the
    page's origin against them (same scheme and port, the item's host or a subdomain), and never fill an item with
    none.
- **How it was solved:** Fleetlayer's browser bridge (between Playwright and the Chrome extension) holds a command
  carrying a marker made with the connection's key, runs the probe and the put in its own isolated world in each
  document of the tab, and rewrites the marker to the outcome. The value goes from the node to the bridge sealed with
  a key derived from the connection's key; the 1Password source checks the origin against the item and seals the
  value to the browser's node only after a strong approval.
- **Where it lives now:** `crates/fleetlayer-node/src/browser_bridge.rs` (fill markers), `crates/fleetlayer-node/src/tools.rs`
  (`browser_fill_secret`), `plugins/1password/src/fill.rs`; `docs/plugins/1password.md` ("Fill a sign-in form").

## Formatting in a git hook from a machine with no Rust toolchain

- **What it is:** dropping `cargo fmt --check` from CI (it finds no bugs and costs an agent a CI round trip) means the
  pre-commit hook must format instead, but agents on a small VM have no rustfmt, and sending the checkout to a build
  server waits for a build slot. Two footguns on the way: rustfmt reading stdin ignores `rustfmt.toml` and the crate's
  edition, so a crate with its own settings (a fork kept at its upstream's style) gets reformatted from top to bottom;
  and two fixers in a parallel hook rewriting the same file lose one's changes. `lefthook run` also installs the hooks
  into the git directory every worktree shares (harmless: a checkout without `lefthook.yml` commits as before).
- **How it was solved:** `scripts/format-rust` uses the local rustfmt, or streams the staged files through the build
  server's rustfmt over one SSH connection with each file's nearest `rustfmt.toml` and edition, and never blocks a
  commit. Lefthook runs the fixers one at a time with `stage_fixed: true`, every tool through mise at a pinned version.
- **Setup per clone:** `mise install && lefthook install` (the hooks go in the git directory every worktree shares).
- **Where it lives now:** `docs/guides/agents-building-software.md` ("Format in a git hook"), `lefthook.yml`,
  `scripts/format-rust`, `scripts/hook-tool`, `scripts/lint`.

## A container base image's CVE fixed in the distribution but not yet in the image

- **What it is:** Trivy flags a HIGH CVE in a distroless image's libssl that Debian has already fixed; `--ignore-unfixed`
  doesn't skip it (a fix exists), and the newest digest of the base still has the old package until distroless
  rebuilds.
- **How it was solved:** an entry in `.trivyignore.yaml` naming the package's purl, with a statement (none of the
  images' programs link OpenSSL) and an `expired_at` a month out, so the scan fails again if the base isn't bumped.
- **Where it lives now:** `.trivyignore.yaml`, `scripts/scan-image`, AGENTS.md ("Formatting, lints and the git hook").

## Telling a VM, a container and a physical machine apart, and drawing an honest network diagram

- **What it is:** a network diagram for a security review needs each machine's kind, its networks and what it
  listens on. A machine can tell some of it itself and not the rest. A container sees its host's firmware (`QEMU` in an
  LXC container on a Proxmox host), so the container's own marks (`/run/systemd/container`, `container=` in PID 1's
  environment, `/.dockerenv`, `kubepods` in its cgroup) must be checked before the firmware's vendor. A VM can't see
  which machine it runs on. Docker, LXC and libvirt bridges hold private addresses no other machine reaches, and a
  global IPv6 address may or may not take connections, depending on the router.
- **How it was solved:** each node reports `placement` in its `node.status` reading. It checks container marks first,
  then the firmware's vendor and product for the hypervisor or cloud (Azure's VMs by their chassis asset tag). It
  leaves out the bridges inside the machine (a Proxmox host's `vmbr*` stays: it holds the host's LAN address) and
  reports only IPv4. Listening ports come from `/proc/net/tcp` and `tcp6` (and `netstat` on macOS). node.yaml's
  `placement: { host: … }` names a VM's host.
- **Where it lives now:** `crates/fleetlayer-node/src/placement.rs`, `docs/dashboard.md` (`node.status`).

## Keeping a plain folder in step with a sync engine: four ways to lose or double files

- **What it is:** a layer that mirrors a folder on disk into a sync engine (Lockbook's, or any other with ids and
  versions) and back. Done naively it loses or doubles files in four ways. Linking a folder that already holds files
  on two machines uploads each file twice, as two files with the same name. A delete from another device that crosses
  an edit made here removes the edited file from disk before the edit reaches anyone. Moving a file into a folder
  that doesn't exist yet in the engine becomes a delete and a create, so the file loses its identity and its history,
  and another device's concurrent edit to it is lost. And when two edits can't merge, a conflict copy with the
  engine's default name ("name copy.md") doesn't say where it came from.
- **How it was solved:** a folder's first round syncs and pulls before pushing anything, adopting each file already
  present on both sides by path (same content: adopted; different: both kept). An edit pushed from disk is marked
  pending until a sync confirms it, and a remote delete never removes a pending or changed file: it goes up again
  instead. A move creates its destination folder first, so the engine moves the same file. Two edits that can't
  merge keep the local one under the name and the other as `name (conflict <device>).ext`. More than 50 deletes in
  one round, from either side, wait for a person to approve or undo them. Each write to disk goes to a temporary file
  beside the target, renamed into place, and the folder watcher ignores those temporary files.
- **Where it lives now:** `crates/fleetlayer-sync-folder` (`src/lib.rs`, tests in `tests/mirror.rs`). To write
  into: a sync guide once the node plugin ships (sc-9523).

## Recording which agent wrote each version of a synced file

- **What it is:** saying "written by the ci session on the server, 10:31" beside every version of a synced file, so a
  person can open a chat with the agent that wrote it. The obvious design (a field in the file's metadata naming the
  writer) has five traps. A field left in place when the content changes credits the next writer's version to the
  last one. One copied from another version, or put there by a server, credits content nobody signed. Two devices
  writing identical content each set their own field, and the version never settles: the loser pushes a change with
  no new content on every sync. A journal of agents' writes that the reader compacts by rewriting the file loses lines
  that hooks append meanwhile, and one line that isn't text stops a line reader for good. And matching a write by
  path and content alone credits an agent when the file is later put back to what it once wrote.
- **How it was solved:** the record is one version's: any change of the content clears it, and only a write that
  brings its own record sets one (merges name nobody). The node signs it, and it names the SHA-256 of the content, so
  a reader checks both and nothing can move it to another version. It's encrypted with the file's key inside metadata
  the account key signs, so the server can't change it, and the server refuses a record that changes without the
  content. The same content from two devices is one version: the first record to reach the server stays. Hooks append
  one JSON line per write to a file per day; the reader reads today's and yesterday's, skips lines it can't parse,
  and deletes only files nothing writes to any more. A report counts only if it came after the file's modification
  time. Names in a record refuse control characters and the Unicode that reorders or hides text, so a dashboard can't
  be shown a look-alike. What it vouches for: the node, by its key; the session is what that node's hooks reported, so
  any process of the agents' Unix user could name another session of the same node.
- **Where it lives now:** `crates/fleetlayer-sync-folder/src/writer.rs` (the record, its check and the journal),
  `crates/fleetlayer-sync` (the stamp beside each version: `write_document_stamped`, `read_stamp`). To write into: the
  sync guide, with the node plugin (sc-9523).

## Alerts that go to a subject nobody subscribes to

- **What it is:** a channel can carry many subjects (one per build-box kind, per alert, per project), and a session
  subscribes to the subjects it owns. A new subject (a new build kind, a renamed alert) has nobody until someone
  subscribes, and its alerts are stored and go nowhere: a build queue waited three hours with nobody told.
- **How it was solved:** senders mark trouble with a `severity`, and trouble nobody subscribes to goes to the fleet's
  trouble fallback (the coordinator or a triage session) with a line saying nobody subscribes; the all-clear follows
  it. `fleetlayer endpoints` lists the subjects nobody heard in the last day. The guide: set a trouble fallback on day
  one, mark your own alerts' severity, and check the unheard list when adding a service.
- **Where it lives now:** `crates/fleetlayer-control/src/unheard.rs`, `docs/events.md` ("Events nobody hears").

## Google sign-in limited to a Workspace domain refuses everyone: ask for the email scope

- **What:** a sign-in service that lets people in through Google, limited to one Workspace domain, refused every
  account: "Google vouched for someone this sign-in doesn't accept: this account isn't in <domain>". Google puts
  `email`, `email_verified` and the Workspace domain claim `hd` in the ID token only when the request asks for the
  `email` scope, and the service asked for `openid profile`.
- **How it was solved:** the sign-in service asks every upstream provider for `openid email profile`; Fleetlayer's
  own services still ask it for `openid profile`. A test checks the start redirect carries the email scope.
- **Where it lives now:** `crates/fleetlayer-oidc/src/lib.rs` (`Oidc::with_redirect` sets the scope),
  `plugins/signin/src/upstream.rs` (the `hd`, `email` and `email_verified` checks). To write into: the sign-in guide's
  Google Workspace section.

## Putting a sync engine's server on the network: limits and replays

- **What it is:** serving the sync engine (Lockbook's protocol: each request signed with the account's key and
  timed) over HTTP. Four things bite. The protocol signs only the request's body, and several requests have the
  same empty body (a sync's file listing and an account deletion among them), so a signed request could be sent to
  a different route than its signer meant. axum reads at most 2 MB of a request body by default, and a document goes up
  whole in one request, so anything larger fails with a bare 413 the client reports as a failed send. A signed
  request stays valid for its whole time window, so anyone who can read one in transit can send it again, a delete
  included. And the server it's forked from wrote each document straight to its final file name, so a crash mid-write
  left a truncated version that every device then failed to read.
- **How it was solved:** the client signs the route with the request, and the server refuses one that arrived on
  another route. Only the two routes that carry a document read up to the configured limit (256 MB by default), at
  most eight at once; every other route reads 1 MiB, a body that stalls for 30 seconds is dropped, any request ends
  after 10 minutes, and at most 256 run at once, so unauthenticated clients can't fill the server's memory. Requests older than five
  minutes, or more than five minutes ahead, are refused as expired, and the server is meant to run behind TLS, which
  keeps requests from being read and replayed. Documents go to a temporary file, synced, then renamed into place and
  the folder synced; a failed write removes its temporary file, and the server removes any left by a crash when it
  starts.
- **Where it lives now:** `crates/fleetlayer-sync-server/src/network.rs`, `src/bin/fleetlayer-sync-server.rs`,
  `src/document_service.rs`. Written into [Run your own sync server](guides/sync-server.md).

## Object Lock only protects what's locked for long enough

- **What it is:** putting a backup or history in an S3 bucket with Object Lock is the usual answer to "a stolen key
  mustn't be able to erase it". Three things undo it quietly. A version locked for N days from when it was written is
  unprotected once it's older than that, even if it was replaced only yesterday and the history promises N days from
  then. A delete on a locked bucket "works" (it adds a delete marker) and the bytes stay, paid for, until a lifecycle
  rule removes them. And a bucket created without Object Lock, a service that ignores the headers, or keys with
  `s3:BypassGovernanceRetention` all accept the lock headers without complaint.
- **How it was solved:** each version is locked for the retention when written, and the index records the bucket's
  version id for it. An hourly pass locks a file's current version again once less than half the retention is left,
  and extends each replaced or deleted version to the retention after that. Two traps found in review: an extension
  without `versionId` goes to the key's newest version, so anyone with the keys could write junk over a name and have
  the junk locked in place of the real copy; and one past-dated or shortening extension (S3 refuses both) made the
  whole pass fail every hour, so a pass skips what it needn't extend and one failure doesn't stop the rest. The guide
  adds a lifecycle rule for noncurrent versions and delete markers, and keys without bypass or version deletes (reading
  the lock back needs `s3:GetObjectRetention`). At every start the server writes a probe locked for a day, reads the
  lock back, tries to remove that version with the governance bypass and checks it's still there; it refuses to start
  if the removal works or the probe isn't locked. Services refuse that removal differently (AWS 403, MinIO 400 "WORM
  protected"), so the version still being there is the proof, not the status code. Signing uses `aws-sigv4` over the
  HTTP client already there (not the whole AWS SDK), checked against AWS's own worked example and against MinIO.
- **Where it lives now:** `crates/fleetlayer-sync-server/src/s3.rs`, `src/history.rs` (`keep_locks`),
  [Run your own sync server](guides/sync-server.md#files-in-a-bucket-locked); `tests/s3.rs` has an ignored test
  against a real bucket (`FLEETLAYER_TEST_S3`).

## A file's history has to survive content that comes back

- **What it is:** a sync server that keeps old versions for a while (so an agent overwriting or deleting files is a
  restore) has to decide when a stored content may go. In a content-addressed store the obvious rule, "remove a
  version's content when its retention passes", deletes the current file when its content returned to an earlier
  version's: the engine names content by an HMAC of the plain text, so putting a file back as it was names the old
  content again. And content an upload has stored but not yet committed is named by nothing, so a cleanup that runs at
  that moment removes it and leaves the file pointing at nothing.
- **How it was solved:** each change records the version it replaced, in the same transaction as the change. Pruning
  forgets versions past the retention, then removes a content only after checking, under the index lock, that it isn't
  the current version, a version still kept, a failed upload's (kept an hour for its retry) or an upload in flight
  (tracked in memory from before its content is stored until its change commits). The health check fails when pruning
  stops succeeding, so a full disk or unreachable storage shows.
- **Where it lives now:** `crates/fleetlayer-sync-server/src/history.rs`, [Run your own sync server](guides/sync-server.md).

## "Sign out everywhere" has to reach the long-lived tokens too

- **What it is:** signing out everywhere ended every browser session and services' sessions, but the apps' device
  tokens lived on the control plane, never expired and didn't hear about it, so a lost phone stayed signed in. Any
  setup that adds a second kind of credential (app tokens, API keys a person mints) beside the browser sign-in hits
  the same gap.
- **How it was solved:** the sign-in service asks the control plane to remove every device the person had by then,
  keeps the request in its outbox and retries until it answers (a control plane that's down mustn't leave the hole),
  and device tokens expire after 90 days unused.
- **Where it lives now:** `plugins/signin/src/logout.rs` (`queue_device_signout`), `crates/fleetlayer-control/src/devices.rs`
  (`remove_all`, `IDLE_EXPIRY_MS`), `docs/plugins/signin.md` (Signing out), `docs/protocol.md` (section 4).

## Google sign-in picks the wrong account

- **What it is:** someone signed in to Google with a personal account as well as their work one clicks "Continue
  with Google", Google signs them in with whichever account it last used, and the sign-in is refused ("this account
  isn't in <domain>") with nothing in the logs to say why.
- **How it was solved:** a Workspace upstream adds `hd=<domain>` and `prompt=select_account` to the authorize
  address, so Google's chooser offers only that domain's accounts and always asks; the `hd` claim check on the way
  back stays the real gate (`hd` in the request is only a hint anyone can remove). Each refused upstream sign-in logs
  one line with the upstream and the reason, never the token's contents.
- **Where it lives now:** `plugins/signin/src/upstream.rs` (`chooser_hint`, `accepted`), `docs/plugins/signin.md`
  (Upstream providers). To write into: the sign-in guide's Google Workspace section.

## A billing node whose 1Password items never arrive

Putting the spend plugin on a node of its own, with a policy that lets only the person read that node (its readings
are money), stopped the 1Password source sealing the node's items: a node the source may not read is missing from its
node list, so it refused the bundle with "has no key yet", and the spend plugin's first read of every account failed on
a missing credentials file. Fix: the deny that hides a private node keeps an exception for the 1Password source's node
(and any other source that seals secrets to it). The spend plugin now waits for its credentials files instead of
spending a read on them (a missing file is a problem after ten minutes), so a late bundle no longer costs AWS's
six-hour interval. Where it lives: `docs/plugins/spend.md` (Setup, Monitoring), `docs/plugins/1password.md`.

## Hashing serde_json's text: key order depends on the rest of the build

- **What it is:** `serde_json::Value` keeps an object's keys sorted, unless the `preserve_order` feature is on, and
  Cargo turns a feature on for every crate in a build when any one crate asks for it. So `json!({...}).to_string()`
  hashed for a signature or an approval gives one hash when the binary is built alone and another in a workspace
  build where some unrelated crate enabled `preserve_order`: approvals stop matching, or match the wrong thing, with
  nothing in the code that changed.
- **How it was solved:** never hash `Value::to_string()`. Either sort keys explicitly before hashing (the node's
  approval gate does), or write the object's text by hand in a fixed order, with each scalar serialized on its own
  (the control plane's start approvals, in the order a workspace build gave them). A test
  pins the exact text.
- **Where it lives now:** `crates/fleetlayer-control/src/route.rs` (`canonical`, `json_text`), `starts.rs`
  (`bound_text`), `crates/fleetlayer-node/src/gate.rs` (`args_hash`, sorted keys). To write into: a guide on building
  approvals or signatures into a plugin.

## Per-tenant S3 credentials that renew without a restart

- **What it is:** tenants sharing one bucket need credentials limited to their own prefix, or one broken-into tenant
  can list and delete another's objects (SSE-C stops reading, not deleting). Cloudflare R2's long-lived API tokens can
  be limited to buckets, not prefixes. Its temporary credentials can be limited to prefixes, and can be minted locally
  from a parent key with no API call (an HS256 JWT signed with the parent's secret; the secret is the JWT's SHA-256, the
  session token `jwt/<jwt>` in base64), from a parent S3 key limited to the one bucket. Cloudflare's API for minting them
  wants an account-wide token instead, so minting locally keeps every other bucket out of reach; checked against real
  R2 with `scripts/cells-r2-check`. But they last at most seven days, and Litestream builds its S3 client once.
  The AWS SDK refreshes credentials that carry an expiry only through a provider such as `credential_process`, and it
  runs that through `sh -c`, which a distroless image doesn't have.
- **How it was solved:** the cell's pod has no keys in its environment. Its AWS config names
  `credential_process = fleetlayer-cells s3-credentials`, which reads the mounted Secret (mounted Secrets update in
  place) and prints the credentials with their expiry. The binary is also installed as `sh`, and under that name runs
  only that command. The provisioner mints and renews each cell's credentials in its Secret.
- **Where it lives now:** `docs/cells.md` (Each cell's storage credentials), `crates/fleetlayer-cells/src/creds.rs`.

## Signing service-to-service requests

- **What it is:** an account service that asks another service to act (make a tenant's database) should prove each
  request without the receiver holding a secret that could forge one. Ed25519 signatures are deterministic, so a retry
  of the same request in the same second carries the same signature and a replay check refuses it. A signature that
  doesn't cover the host can be replayed against another service that trusts the same key.
- **How it was solved:** the signature covers the time, a random nonce, the method, the Host header, the path with its
  query and the body's hash. The receiver keeps only public keys, refuses more than 300 seconds of skew, and remembers
  (key, nonce) for the window. Only a request whose signature is valid takes a place in that list.
- **Where it lives now:** `docs/cells.md` (Requests), `crates/fleetlayer-cells/src/provision.rs`.

## Offering only the agents a machine can run

- **What it is:** herdr lists every agent kind it knows how to start (`herdr agent start --help`), installed or not, so
  a "start a session" menu built from it offered Gemini, Amp and the rest on machines that had only Claude Code and
  Codex. A node running as a service often has a shorter `PATH` than the person's shell, so checking `PATH` alone hides
  agents that are installed.
- **How it was solved:** the node marks a kind `notInstalled` when its program isn't on its `PATH` or in the places
  installers use (`~/.local/bin`, Bun, npm and nvm globals, Cargo, mise shims, Homebrew) and `node.yaml` doesn't name
  it. New Session hides those. Starts still accept them, so one in an unusual place still starts from the CLI. Model
  menus and presets come from `node.yaml` (`harnesses.<h>.models`, `presets:`).
- **Where it lives now:** `docs/harnesses.md` (Models and presets), `crates/fleetlayer-node/src/sessions.rs`
  (`installed`).

## A page in the agent's browser shows a token, and the snapshot carries it to the model

- **What it is:** an agent adding scopes to a Slack app in the person's browser ran a broad `browser_find` on the app's
  OAuth page. Playwright MCP's result lists every text box with its value, so the bot token went into the agent's
  transcript and the model provider's logs, and had to be revoked and replaced. A skill rule ("search such pages by
  exact label") is easy to miss.
- **How it was solved:** the node sharing the browser redacts credential-shaped text from every tool result before it
  leaves the machine: well-known prefixes (Slack `xox?-`, GitHub `ghp_`, AWS `AKIA`, `sk-ant-`…), JWTs, PEM private
  keys, and long random-looking base64 outside links (an entropy test, so camel-case words, hashes, paths and document
  IDs in URL paths pass, a query's values don't), plus values by context whatever their shape: cookie and
  authorization headers (a session cookie is worse than a bot token), fields labelled as secrets, passwords in links.
  It walks the JSON result string by string, never the message's ID or method, so the line stays valid and
  screenshots' base64 is left alone, on every frame to the agent (the node's own replies too), and publishes a
  `browser.secret_redacted` event naming only the page's host and first path segment (a path can carry a token).
  Footgun: a channel the control plane keeps for itself refuses a node's events, silently from the node's side.
  Screenshots aren't covered (that would take OCR).
- **Where it lives now:** `docs/guides/browser.md` (Tokens a page shows stay on the laptop),
  `crates/fleetlayer-secrets/src/shapes.rs`, `crates/fleetlayer-node/src/browser_redact.rs`.

## Full-text search over agent transcripts returns junk from base64 and hex

- **What it is:** agent transcripts are full of encoded data: pasted screenshots as base64, hex dumps, tokens, keys.
  A full-text index (SQLite FTS5 with the unicode61 tokenizer) splits a base64 run into "words" at every `+` and `/`,
  so a short search like `SUhE` or a short hex string matches fragments inside pictures, and every excerpt around
  such a hit is a wall of noise. Prefix matching on IDs (`4c18` for a commit) isn't on by default either.
- **How it was solved:** before a row is stored, runs of 65 or more letters, digits and `+/=_-` are replaced by `…`
  when they hold letters and digits both, at least ten different characters and under one separator in ten. That
  catches base64, base64url and hex, and leaves IDs (a SHA-256 in hex is 64), paths, `snake_case` names and padding
  alone. The cleaning counts as a new generation of the scrubber, so rows stored before it are cleaned once. The scan
  used before the index catches up drops hits found only inside such a run. A query word of letters and digits, four
  characters or more, gets FTS5's `*` prefix.
- **Where it lives now:** `docs/protocol.md` (Transcript search), `crates/fleetlayer-node/src/index.rs`
  (`without_blobs`, `quoted`).

## Model-checking a file sync's mirror: the races tests never hit

- **What it is:** a mirror between a plain folder and a sync engine reads, checks and writes files while people and
  agents keep saving them. The orders that lose a save are rare, and ordinary tests never set them up. A small model
  in stateright (MIT, a Rust crate) of two devices, one file and the server, with a person able to save or delete
  between any two of the mirror's disk or engine operations, found five in code that passed every test. Each is fixed
  and kept in the model as a switch, so a test shows each fix is needed. Gotchas found on the way:
  - Check-then-replace can't be made safe with plain renames: there's always a moment between the check and the
    rename. Swap in one step instead (`renameat2` with `RENAME_EXCHANGE` on Linux, `renamex_np` with `RENAME_SWAP` on
    macOS, both in `rustix::fs::renameat_with`), then check what was swapped out and keep it if it changed. For a
    delete, rename the file aside in one step, check it, then remove it or put it back with a hard link (which won't
    replace anything that appeared meanwhile).
  - Note the size and time of the temporary file before renaming it into place, never of the path after: a save
    made just after the rename is otherwise taken for your own write and never sent.
  - A three-way merge whose result can't be written back must keep the old base. Recording the merge as the base
    makes the next merge, from a file that never saw the other side's changes, undo them.
  - A version the mirror wrote but no sync has carried is still pending: a delete from elsewhere can drop it in the
    engine, and the mirror must then keep the file, not remove it as synced.
  - "Delete wins" loses edits the deleter never saw: an edit that reached the server first should beat a delete
    made from an older version.
  - Writing the model's rule needs care: "nothing lost" means every version a person wrote is still somewhere, or was
    merged into something that is, unless a person deleted it after seeing it. Values that remember what they were
    made from make that checkable in every state. Model the merge as a real three-way merge (our changes plus theirs
    since the base); a merge that simply keeps both sides hides the base bug.
  - The diagrams on the docs page are drawn from the model by a test, so the page can't drift from it.
- **How it was solved:** sc-9734; the model, its checks and the generated diagrams in `crates/fleetlayer-models`, the
  fixes in `crates/fleetlayer-sync-folder` (`src/replace.rs`, `src/lib.rs`) and the engine's syncer
  (`crates/fleetlayer-sync/src/subscribers/syncer.rs`).
- **Where it lives now:** `docs/internals.md` (the page), the blog idea sc-9854. To write into: a guide on checking a
  sync design before shipping it.

## A new crate and `scripts/on-dev lock -p`

- **What it is:** `scripts/on-dev lock -p <crate>` fails for a crate the lock file doesn't have yet ("did not match any
  packages"). `scripts/on-dev lock --workspace` adds it without touching other versions, but also rewrites
  `plugins/matrix/Cargo.lock` (its own workspace): check that diff and leave it out if it's unrelated.
- **Where it lives now:** here, until `scripts/on-dev lock` learns new crates.

## A key-holding sidecar service that enrols itself, without the main service holding its key

- **What it is:** a hosted tenant's control plane must not hold the tenant's signing key, so the key lives in a second
  pod (a signer) that links to it as a node. Nobody is there to enrol that node by hand, a restarted control plane must
  not mint a new token each time, and the control plane can't know the plane ID before the key exists. Kubernetes gives
  more footguns: a Secret volume is read-only, so a token the node rewrites can't live there; the manager's failover,
  which deletes "the cell's pods", deleted the signer's too until pods were told apart by a template label; a volume's
  root and an emptyDir belong to root, so a process that makes its state or socket directory private (chmod 0700)
  fails with "Operation not permitted" unless that directory is one it made itself, inside; a
  health check that fails while the plane waits for setup gets a new cell rolled back.
- **How it was solved:** the provisioner writes a one-time join token to the signer's Secret and the token's hash into
  the control plane's Secret, and can't change either afterwards. Both pods' settings are built into the release's
  image and written by their first step, so the admission policy's pin on the release decides them, and the manager's
  volume claims can't be clones (a clone of the signer's claim would carry its keys into another pod). The control plane adds the node at start with that hash
  (once per token; a node that never joined gets its token renewed at the next start), the signer's init step copies the token onto its own volume (only if absent),
  and the node trades it for its own token there. `plane_signer.id: first` pins the first card's ID and audits the
  pin; until then health reports no problem. The admission policy pins each kind of pod (labelled control or signer)
  to its own containers, service account and volumes.
- **Where it lives now:** `docs/cells.md` (What it runs), `docs/plane-identity.md` (Set it up),
  `crates/fleetlayer-cells/src/render.rs`, `crates/fleetlayer-control/src/node_tokens.rs`.

## Setting up a hosted tenant's signing key without the host ever holding its recovery key

- **What it is:** a hosted control plane's identity has a recovery key that can replace every other key, so whoever
  holds it owns the plane. If the host makes it, the host can take the plane over later. Sealing it to the customer's
  device means a device step at sign-up, a sealed copy to keep and an extra code on the recovery kit.
- **How it was solved:** the customer's app already makes a recovery kit (one seed, written down) for the plane's root.
  It derives the plane signer's recovery key from the same seed (HKDF with its own label) and sends only the public
  half with a setup code. The signer makes its first key around it and never holds the recovery key, the plane's ID
  (a hash of both public keys) is pinned at once, and the same code then makes the root. The request is repeatable (an
  app that crashed asks again and gets the same plane), another key is refused, and the setup code is made with the
  tenant, shown once (only its hash is kept) and replaceable until the root exists. The account service learns the
  plane's state from the manager's health checks, so the provisioner needs no network path or admin rights in each
  tenant.
- **Where it lives now:** `docs/plane-identity.md` (A plane set up by its owner's app), `docs/cells.md`,
  `plugins/plane-signer/src/main.rs` (`init_for_owner`), `crates/fleetlayer-control/src/plane.rs` (`post_init`).

## Sending any file from a phone app to an agent, without running out of memory or leaking metadata

- **What it is:** letting a person send a PDF, a log or a spreadsheet to an agent from a phone (its picker and the
  system share sheet), as pictures already go. An iOS share extension has about 120 MB of memory and the person may
  pick a film; a picture's metadata (where it was taken) shouldn't go to a session that takes files but not pictures;
  and Android's catch-all share filter also catches plain text.
- **How it was solved:** the size is read before the bytes (iOS `fileSizeKey` inside `loadFileRepresentation`'s
  callback, a mapped `NSData` in the app's picker; Android `OpenableColumns.SIZE`, then at most limit + 1 bytes, off
  the main thread). A file too big arrives with its name and size and is refused by name before sending. Pictures are
  told by their first bytes (HEIC's `ftyp` brand, TIFF and raw photos, JPEG XL), never by the type the sending app
  claims, and drawn afresh as JPEG or refused, never sent as they are. Android reads only other apps' `content://`
  URIs (a `file://` one could name the app's own private files) and at most four whole pictures from one share. Android takes
  `EXTRA_TEXT` into the message box. The node's `File: <path>` lines are turned back into file chips in the chat, so
  files sent from any client show the same.
- **Where it lives now:** `docs/guides/phone-app.md` (the share sheet), `apps/mobile/shared/.../core/Files.kt`,
  `ui/Pictures.*.kt`, `apps/mobile/iosApp/iosShare/ShareViewController.swift`.

## Testing an iOS share extension across apps in the simulator, unattended

- **What it is:** checking that sharing from Files or Photos into your app's share extension works end to end (the
  extension loads the file, refuses one too big, sends), and that your app's file picker does, without a person
  tapping through it on a phone. The extension runs in the sharing app's process, reads the main app's sign-in from an
  App Group and the Keychain, and needs files already in Files and Photos.
- **How it was solved:** XCUITest drives the other apps by bundle ID (`com.apple.DocumentsApp`,
  `com.apple.mobileslideshow`): long-press a file, Share, then the extension's cell (`shareCell`, labelled with the
  app's name). The extension's own screen shows up in the host app's element tree, so it's tapped and read like any
  other. Files' "On My iPhone" is the `File Provider Storage` folder in the App Group container whose metadata
  identifier is `group.com.apple.FileProvider.LocalStorage`: copy files there before the test. `xcrun simctl addmedia`
  puts a photo in Photos, whose grid cells are images that aren't "hittable" (tap their centre by coordinate). For a
  fleet to send to, a debug-only launch argument (`-demoShare`) has the app leave its made-up demo fleet in the
  extension's handoff, and the extension answers made-up addresses itself, so nothing needs a real sign-in. The tests
  run with the Mac's screen locked. Compose Multiplatform's iOS views expose their text to XCUITest; icon-only buttons
  without a content description don't, so they're tapped by position.
- **Where it lives now:** `apps/mobile/iosApp/UITests/FileTests.swift`, `apps/mobile/iosApp/scripts/file-tests`,
  `apps/mobile/shared/.../Launch.kt` (`launchShareIn`, `demo`).

## A dashboard people can watch but not act from

- **What it is:** a dashboard for people who should see a fleet without approving, writing to sessions or changing
  anything (a hosted plane's dashboard before its devices can sign in, a wall screen, an auditor).
- **How it was solved:** one setting, `view_only: true`. The dashboard leaves every route that changes something out
  of its router (they answer 404, so hiding a button can't be undone by posting the form), strips the forms for them
  from every HTML answer (a form added later needs no gate of its own), and says it's view-only on every page. A
  hosted cell runs one per cell in its own pod, signing people in with browser keys the plane's owner pairs.
- **Where the knowledge lives now:** `docs/dashboard.md` (Set it up), `docs/cells.md`, `plugins/dashboard/src/view_only.rs`.

## Per-instance secrets and addresses when the pod spec is pinned per release

- **What it is:** an admission policy that pins every pod of a release exactly (image, command, environment, mounts)
  can't take a per-customer value (a token, a public address) in the pod spec, yet each customer's dashboard needs
  its own.
- **How it was solved:** per-instance values live in a per-instance Secret, mounted at a fixed path; the settings, the
  same for every instance, name files (`token_file`, `base_url_file`, `dashboard_file`), and the control plane takes a
  token only as its hash (`view_token_at_start`). The Secret is made first and read back, so a retried create puts the
  hash of the token that's really there beside it; a file that isn't there yet means "not set up", never a crash, and
  a clash (a token of that name with another scope) is logged, not fatal, since a control plane that won't start can't
  be asked to fix it. Check per-instance patterns (a public address) as strictly as the consumer will, at the place
  that writes them.
- **Where the knowledge lives now:** `docs/cells.md`, `docs/browser-keys.md` (The dashboard's side),
  `crates/fleetlayer-cells/src/provision.rs`.

## "Didn't answer in time" isn't "not delivered": messages between agents

- **What it is:** an agent that messages another session and hears a timeout sends again, and the message arrives
  twice. Or it hears "not delivered" when it was. Agent-to-agent messaging meets every distributed-systems trap at
  once:
  - retries with fresh IDs;
  - a dedup record written before the attempt, so a retry after a real failure is answered "already delivered";
  - dedup memory lost in a restart;
  - timeouts that don't nest: a later hop waits longer than the one before it, so a message the sender gave up on
    arrives after the retry's answer;
  - a channel that falls back to typing into the terminal after an ambiguous failure, even into the agent's own
    approval prompt.
- **How it was solved:** a stateright model of the send path (`crates/fleetlayer-models/src/local_send.rs`) with one
  switch per fix, each switch off giving its counterexample. Then:
  - a session's resend keeps its delivery ID only while the last answer said it may still arrive: keeping one ID per
    text for ten minutes, the obvious fix, swallows a second "yes" sent after the first was delivered;
  - IDs claimed before the handover, forgotten only on a certain failure, and kept on disk;
  - a deadline carried hop to hop, never handed over once it's passed;
  - every ambiguous error marked "may have arrived";
  - a Codex steer that got no answer is never followed by a new turn or by typing.
- **Where it lives now:** `crates/fleetlayer-node/src/deliver.rs`, `docs/protocol.md` section 5,
  [Internals](internals.md#a-message-to-a-session-it-arrives-once-and-the-sender-is-told-the-truth), and the
  fleetlayer skill's Messages section.

## Scanning a QR code in a Compose Multiplatform app, without Google Play Services

- **What it is:** reading a QR code with the camera on both iPhone and Android from shared Compose UI (here, a
  browser's pairing code), with a permissive licence and nothing from Google Play Services, and testing the screens
  around it in a simulator that has no camera.
- **How it was solved:** a small `expect` composable with one actual per platform. On iOS, AVFoundation from Kotlin:
  an `AVCaptureSession` with an `AVCaptureMetadataOutput` for `AVMetadataObjectTypeQRCode`, its delegate an `NSObject`
  kept in `remember` (AVFoundation holds it weakly), the session started and stopped off the main thread, and the
  preview layer in a `UIView` subclass whose `layoutSubviews` sets its frame (a `UIKitView` doesn't size sublayers).
  The camera prompt's text is `NSCameraUsageDescription`. On Android, CameraX's `PreviewView` in an `AndroidView`, an
  `ImageAnalysis` that keeps only the latest frame, and ZXing core's `QRCodeReader` over the frame's luminance plane
  (`PlanarYUVLuminanceSource` with the plane's row stride as its width); the permission through
  `rememberLauncherForActivityResult(RequestPermission())`, and `uses-feature android.hardware.camera.any` set to not
  required. The simulator has no camera, so the screen also takes the code pasted, and the UI test pastes it. In
  XCUITest, Compose's text fields show up as text views, single-line ones included.
- **Where it lives now:** `apps/mobile/shared/src/*/kotlin/ai/fleetlayer/mobile/ui/Scanner.*.kt`,
  `ui/BrowsersScreen.kt`, `apps/mobile/iosApp/UITests/PairingTests.swift`.

## A queue you release in one go loses everything on a crash

- **What it is:** holding messages for an agent that's paused (out of usage, waiting for a reset) and handing them
  over when it carries on. The obvious release (take the list off the disk, then deliver each) loses the whole list if
  the process dies in between. A message sent during the release overtakes the held ones, and a failed handover that's
  only logged is a message nobody hears about again.
- **How it was solved:** a stateright model (`crates/fleetlayer-models/src/usage_holds.rs`) with one switch per fix.
  The release drains the list on disk, removing each entry only after its handover. Delivery IDs kept on disk make a
  handover repeated after a crash a no-op. New messages queue behind a release that's running, and failures are
  reported as an event.
- **Where it lives now:** `crates/fleetlayer-node/src/hold.rs`, `release` in `deliver.rs`, `docs/usage.md`
  ("Pausing"), [Internals](internals.md#messages-held-for-a-paused-session-none-lost-none-twice-in-order).

## "Didn't start" and "didn't answer in time" need different recoveries

- **What it is:** replacing one agent session with another in the same terminal tab (switching harness, say from
  Claude to Codex) through a coordinator that starts the new one. If the old session is resumed whenever the start
  reports an error, a start that merely took too long leaves two agents in one tab. If the coordinator deletes its
  record on any error, the new agent can't find its handoff note. A switch held only in memory, cut short by a
  restart after closing the old session, leaves the tab with no agent at all.
- **How it was solved:** a stateright model (`crates/fleetlayer-models/src/handoff_switch.rs`) with one switch per fix.
  Only an error that says for certain nothing started counts as a failure. An unsure one waits for the local start of
  the tab to end, then looks in the tab. The switch is kept on disk from just before the close, and finished after a
  restart.
- **Where it lives now:** `crates/fleetlayer-node/src/switch.rs`, `start_checked` in the control plane's
  `handoffs.rs`, `docs/usage.md` ("Switching a session to another agent"),
  [Internals](internals.md#switching-a-sessions-agent-one-session-in-the-tab-and-it-can-read-its-note).
- **Following main without a build host of your own.** A second fleet wanted to run every green commit of main like
  the first, but main builds lived only on the first fleet's private registry. Solved by publishing each green main
  commit as a signed prerelease (`main-<sha12>`, sc-10184) and `update: channel: main` on nodes. Footguns: commits get
  skipped on busy days (builds run one at a time), so a plane on a commit with no build holds main-channel nodes; order
  by `build.json` height, never by date or tag; never roll a control plane back past a migration (it refuses to start).
  Lives in docs/releasing.md and the node-services guide.
- **A key an agent needs, pasted into its chat.** The fastest way to unblock an agent asking for an API key is to paste
  it, and that sends it to the model's provider, into the transcript and to anything that reads the fleet view. Solved
  by `fleetlayer secrets put <name> --node <node>` (sc-10117): sealed on the person's machine, kept only on the agent's
  node, filled in by `fleetlayer secrets run`, the session told only its name. Footguns: the target must be online
  (nothing is kept to send later), a rebuilt putting node is refused until the target forgets its old key, and a
  dashboard form (coming) gets its JavaScript from whoever serves the dashboard, so the
  CLI and the phone are the stronger routes. Lives in docs/credentials.md and the day-to-day guide; worth a guide of
  its own for households sharing one plane.


## Adding a non-technical family member: what the inviter must do first

A dry run of the common case (a technical person sets up the fleet, then invites their non-technical partner) on a
throwaway plane. Each step below was hit for real:

- **Members couldn't use the phone app.** Without a `sign_in` rule on `service:mobile`, the app's sign-in ended on
  "No access" right after a member's passkey, while admins got in, so the inviter never saw it. Fixed: everyone may
  sign in to the app by the built-in default.
- **Handing over a machine had to wait until they'd signed up.** `node owner` refuses a handle that hasn't joined.
  Fixed: `invite add --node <machine>` names it in the invite, and it becomes theirs when they join.
- **Refusals read like code to a family member.** The app showed `person:masha may not attach …`. Fixed: people get
  "You can't chat in … If you need it, ask one of this place's admins"; the rule stays in the audit log.
- **A shared project needed a rule.** A team's members could only read the sessions on its machine. Fixed: by default
  they chat in them and start new ones; closing or stopping one still takes a rule.
- **Their own Unix user needs the agent installed.** A new user's login shell must find `claude` (with the
  machine's usual `~/.profile`), and be signed in, or every session exits at once.
- **Name the plane with `--name`.** `tenant rename default home` changes only the slug; the invite page says "Join
  Default" until `--name` sets the name people see.
- **Passkeys belong to the domain.** A throwaway sign-in service under the same domain as the real one makes passkeys
  for that same domain, so a test leaves extra passkeys in the testers' password managers.

Where it lives now: the household guide (`docs/guides/household-and-company.md`, step 2) and the sign-in plugin's
docs. Rough edges still open are stories on the Fleetlayer board.

## Two fleets that deploy every commit, and the protocol between them

- **What:** with federation, and with more than one person's fleet following main, a newer control plane talks to an
  older one (and a newer node to an older plane) every day. Before versioned contracts, every check was an exact match
  on a single number, a few wire types refused unknown fields (so even an added field broke the other side), and the
  phone sent no version at all. A break showed up as a strange error, or a silent half-connection.
- **How it's being solved (sc-10181):** every protocol and format that crosses a process or a machine is a contract
  in one registry file (`contracts.toml`), with a version, the oldest version accepted, a stability level and
  capabilities. Handshakes swap `{versions, capabilities}` and settle on the highest common version; features gate on
  capabilities. During alpha a break bumps the version with no overlap, so the two sides refuse each other with a
  message that names who must upgrade. Conventions borrowed: LSP/MCP initialize, protobuf's unknown-field rules,
  Kubernetes' stability stages, Matrix's `/versions`, TLS's transcript binding against downgrades. Footgun: a node link
  or peer link bump refuses every node or peer that hasn't updated yet, so a fleet that deploys every commit sees a
  short gap; tell the operators first, and update the plane and nodes together.
- **Where the knowledge lives now:** [Versions and compatibility](compatibility.md); guide to write: "Upgrading a
  fleet and the fleets it's connected to", once the handshakes use contracts.

## Compose Multiplatform's text field on a new iOS: paste stopped working

- **What it is:** on iOS, Compose Multiplatform draws the screen itself and rebuilds text input over it (the keyboard
  connection, the edit menu, selection, copy and paste). On iOS 27 pasting into the phone app's message box put
  nothing in it, while the same UI tests all passed on iOS 26. Turning on Compose's experimental native text input
  didn't fix it. Selecting in a message also behaves unlike iOS (a press-and-drag scrolls the chat, no auto-scroll at
  the edge, a tap clears the selection instead of offering Copy). A testing footgun on iOS 27: a UI test runner isn't
  allowed to read the app's pasteboard ("Operation not authorized") and reads it as empty, so check a copy by pasting
  it into a field in the app.
- **How it was solved (sc-10158):** the message box became a `UITextView` inside a `UIKitView`, so iOS does the
  text editing itself; Android keeps Compose's field, which is Android's own. Footguns in the join: Compose has to set
  the height (the text view reports it), Compose's focus has to follow the text view or "tap outside to dismiss" stops
  working, the view has to be placed as an overlay or its rounded corners show the window behind, and Kotlin/Native has
  no `accessibilityIdentifier` on `UIView` (set it by key-value coding). Selecting text in messages goes the same way
  (sc-10159): a native read-only text view in a sheet.
- **Where the knowledge lives now:** [The phone app](guides/phone-app.md) (Screens); guide to write: "Text input in
  a Compose Multiplatform app on iOS: when to use a native text view".

## Rules a person writes for their own agents that every fleet needs

- **What it is:** someone running many agents on several machines ends up writing the same rules into their own
  global instructions and their agents' memories, one incident at a time: ask questions where they'll be seen and
  don't freeze the session doing it, never poll CI, resume sessions by ID, reopen them without a prompt, take a build
  slot before heavy work, monitor everything in the background, never put secrets in chat, squash onto the merge base,
  never search a whole home folder on a Mac (privacy prompts). An audit of one fleet's personal setup found about forty
  such rules spread over hundreds of memory files, mostly duplicated across projects, while the published skills
  described commands but not habits.
- **How it was solved:** the generic ones became Fleetlayer's: a short `basics.md` that Claude Code loads in every
  session through a `SessionStart` hook (whose output Claude Code adds to the context, and again after compaction, so
  no one's `CLAUDE.md` is edited), and a `fleetlayer-practices` skill with each rule in full. Footguns: Claude Code's
  question tool blocks the session until it's answered, so the rule is to ask after everything else is done, not to
  ask and wait; Codex has hooks too, but a new hook stops each new Codex TUI at its "hooks need review" screen, so
  Codex reads the file through a line in its `AGENTS.md` for now.
- **Where the knowledge lives now:** [Tell your agents about Fleetlayer](guides/agents-know-fleetlayer.md),
  `skills/fleetlayer/basics.md`, `skills/fleetlayer-practices/`; guide to write: "The habits a fleet of agents needs,
  and how to teach them once".

## A harness's question tool stops the agent until the person answers

- **What it is:** Claude Code's AskUserQuestion (and every harness's equivalent) blocks the session: until the person
  answers, it hears no messages, no CI results and no other session. With many agents, one question asked at night
  stops that agent's work until morning, and a person who answers from their phone has to find the session first.
- **How it was solved (sc-10149):** questions that don't block. The agent runs `fleetlayer ask` and carries on; a
  plugin on its node keeps the question and puts it on the session for every app to show (a form on the session's
  meta), the first answer from any device is taken, and it comes back to the session as a message with the question's
  own delivery ID, so it arrives once even across a restart. Only a signed-in person's answer counts. Footguns found
  on the way: checking "who may answer" only on the control plane misses another name for the same session (the node
  must check); one plugin's form ID can't be reused by another, or it takes the other's answers; a plugin's questions
  must go when it stops.
- **Where the knowledge lives now:** [fleetlayer-questions](plugins/questions.md), the `fleetlayer-questions` skill,
  and [Questions for a person](protocol.md#questions-for-a-person-forms-on-a-session) in the protocol.

## Sealing to a person's devices: trust comes from a pinned root, never from the server's list

- **What it is:** a node encrypting summaries for the plane's admins' phones and laptops gets their keys from the
  control plane, the very party it's hiding them from. A key list served as-is lets the server add a key of its own.
- **How it was solved:** each device's sealing key is bound to it by a signature from an admin key in the plane root;
  the node checks the root's chain from version 1 against a root ID its own Unix user pinned (a person typed it) and
  against how far it has checked the chain before (or a server hides an admin's removal by serving an older chain),
  takes one binding per current admin, the newest, and remembers the newest time per admin so a replaced key can't be
  served again. It picks the pin by the root it used, never by an address the server can move it to. No pin, no
  devices: nodes only. Footguns: the pin is per Unix user and per config folder (a service may not see the shell's
  `XDG_CONFIG_HOME`), so pin as the user the node runs as; in one reply a server can list an admin's old and new key,
  so pick the newest per admin before trusting any (sc-9683, found in review).
- **Where it lives:** `crates/fleetlayer-node/src/seal_devices.rs`, `fleetlayer_plane::root::check_pin`,
  `docs/plugins/summaries.md` (Sealed summaries), `docs/plane-root.md`.
## A machine restored from a snapshot can't link: every key the control plane pins must come back, or the machine must join again

- **What it is:** a rented box resumed from a snapshot by its own scripts, which wiped and remade the node's keys, joined
  with a fresh join token but was refused at every link ("presented a different sign key"). The control plane pins three
  keys per node (age, post-quantum, sign); the join re-pinned two. Meanwhile the fleet view showed the box online on an
  old version, and an auto-deployer that read "not linked on the new build" rolled back two good builds.
- **How it was solved (sc-10329):** a join drops the sign key's pin, as `node add` does; a link counts as online only
  after its hello is welcomed; a refused node carries `linkRefused` in the fleet view; the machines plugin keeps the sign
  key with the others across a pause.
- **Where it lives now:** docs/protocol.md (joining, the fleet view), docs/plugins/machines.md (pause and resume). The
  guide: snapshotting and restoring a node (which keys to keep or remake, and what a join token does), and how a deploy
  health check should read `online`, `lastSeenAt` and `linkRefused`.

## Who reads a machine's sealed summaries: the owner a person confirmed, never the server's word

- **What it is:** on a plane with several people, every node a node had anchored read its summaries, so a member's
  summaries reached other members' machines and the admins'. The owner of a machine has to come from somewhere the
  control plane (which the sealing hides things from) can't change.
- **How it was solved (sc-10322):** the sign-in service records each node's owner when an admin confirms its key with
  their passkey; a node asks it, with a signed request, for its own owner and each anchored node's, and seals only to
  the nodes whose owner equals its own (nobody's, the admins', is equal only to nobody's). An owner it can't check
  leaves that node out, never in. It starts by itself the first time the sign-in service shows two people's (or a
  person's and a team's) machines, never for nobody's or the organisation's (a one-person plane with an unowned server
  stays as before), and stays on (sc-10378: never on the plane's word, which could turn it off); `summaries:
  {same_owner: false}` keeps it off. Footgun: nodes confirmed before owners were recorded have none, so turning it on
  before every node has one drops their readers; record them all at once on the sign-in service's `/workload/owners`
  (sc-10377), then check with `fleetlayer identity status`.
- **Where it lives now:** `crates/fleetlayer-node/src/sealed.rs` (`same_owner`), `crates/fleetlayer-node/src/openbao.rs`
  (`owner_of`), docs/plugins/summaries.md (who can read them). The guide: upgrading a shared plane to per-owner sealing.

## A handshake that compares public keys proves nothing: prove possession, and require it once it's been shown

- **What it is:** a node's hello sent its age public keys, and the control plane compared them with their pins. Those
  keys are public by design (sealing to a node needs them, and the node list shows them), so anyone holding a copied
  node token could replay them, leave out the optional sign key, be welcomed as the node and push the real one off.
  Requiring a proof from every node at once wasn't possible either: a node that can't link doesn't update, so a control
  plane that refused old builds would strand them.
- **How it was solved (sc-10343):** the control plane hands each link a one-time challenge (`link/challenge`), and the
  hello signs it, with the hello's keys, under its own domain with the node's sign key. The control plane records that a
  node has proved its key and from then on refuses a hello without a proof: a ratchet per node, so old builds still link
  to update and every node is protected from its first proof on. A link also serves nothing (notifications included)
  until it's welcomed, and refusals from links that were never the node's don't feed the deploy health check.
- **Where it lives now:** docs/link.md (`link/hello`, `link/challenge`), docs/protocol.md section 12. The guide: why a
  handshake must prove possession of a key rather than name it, and how to roll out a new proof without stranding old
  clients.

## A health check that counts connections counts the ones you refused

- **What it is:** the control plane's `/healthz` reported `linkedNodes` from its table of open links, and a node
  refused at its hello (its keys no longer matched their pins) kept an open link for a while and kept reconnecting, so
  it counted as linked. A deploy's health gate passed while the node couldn't do anything, and nothing an agent
  listened to said so: the refusal showed only in the fleet view.
- **How it was solved (sc-10344):** `linkedNodes` counts only links whose hello was welcomed; each refused node is a
  `/healthz` warning and an `access` event (`node.link_refused`, once per reason); and a node whose token keeps
  opening links that never prove its keys raises `node.token_misused` and a degraded `/healthz` line, saying a join
  replaces the token.
- **Where it lives now:** docs/events.md (the `access` channel), docs/protocol.md (the fleet view), deploy/README.md.
  The guide: what a deploy health check should count, and alerting on authentication failures without alerting on
  every reconnect.

## Confirming someone else's machine: name its owner first, and confirm again after a handover

- **What it is:** an admin confirming a node's key at the sign-in service records the owner the control plane names at
  that moment. Setting up a family member's laptop before naming them its owner records it as the admins' (nobody's),
  and secrets their phone puts on it are then refused. Nodes confirmed before owners were recorded have none at all.
- **How it was solved (sc-10322, sc-10117):** the confirm page shows the owner it will record; `fleetlayer-control node
  owner <node> <person>` before confirming names the right one, and `fleetlayer identity enrol` after a handover (or on
  a pin from before owners were recorded) starts a new confirmation. `fleetlayer identity status` shows the owner the
  node reads.
- **Where it lives now:** docs/guides/openbao.md (each node), docs/plugins/signin.md, docs/credentials.md (from a
  person's device). The guide: handing a machine to someone, and what an owner decides (whose devices may put secrets
  on it, whose summaries it gets).

## Tabs in a docs page that work with JavaScript off

- **What it is:** a docs page with two versions of the same content (one for someone non-technical, one for the person
  setting things up), shown as tabs, which must work without JavaScript, stay readable on GitHub and keep both
  versions in the Markdown copy agents read. Starlight's own tabs need MDX and JavaScript.
- **How it was solved:** the doc marks a `<!-- tabs -->` block of `## ` headings; the site turns each into a
  `<section id>` with a bar of `#links` at its top, and CSS shows the first unless another is the URL's target. The
  footgun: `.tabs:has(.tab:target) .tab { display: none }` outweighs `.tabs .tab:target { display: block }`
  (`:has()` counts its argument), so a click hid every tab. Scope both no-JS rules with `:not([data-active])` and let
  the script's state override them, since `history.replaceState` doesn't change `:target`. A page with tabs turns off
  Starlight's table of contents, whose links into the hidden tab would lead nowhere.
- **Where it lives now:** `site/scripts/tabs.mjs` (and its tests), the `.fl-tabs` rules in `site/src/styles/docs.css`,
  the script in `site/astro.config.mjs`, `docs/what-is-fleetlayer.md`.


## Keeping a shared relay from reading what it carries back to one reader

- **What it is:** a hub that relays one machine's private data (a conversation, search results) to whoever asked can
  read it on the way, even if the data is only ever meant for one reader. Encrypting to a fixed key isn't enough: the
  hub can replay an old answer for a new request, move an answer between requests, or answer in the clear in the
  source's name.
- **How it was solved (sc-10323):** each request carries a fresh random nonce; the source signs and seals the answer to
  that one reader, with the nonce and the request's own parameters inside; the reader checks the signer, the nonce,
  the parameters and what the hub could see outside. A reader that once got a sealed answer from a source refuses a
  clear one from it. The hub keeps only what it needs to route and to apply its access rules (which session, which
  offsets), which is written down as what it still sees.
- **Where it lives now:** docs/envelopes.md (Sealed transcripts), crates/fleetlayer-node/src/sealed_transcripts.rs.
  The guide: end-to-end sealing through a relay you don't run, and the metadata it still sees.

## Signing something other than a sign-in with a passkey, and checking it somewhere else

- **What it is:** you want a person's passkey to approve one specific thing (a secret going to a machine) and a third
  party (the machine) to check that approval itself, not the website that showed the prompt. WebAuthn only signs a
  challenge, and the passkey's prompt names only the site, never what's being approved.
- **How it was solved:** make the challenge the SHA-256 of a domain string and the exact bytes being approved, so the
  assertion can't stand for a sign-in or anything else. The checker fetches the passkey's public key from the site that
  registered it (by the SHA-256 of the credential ID) and checks the assertion the way a relying party does, by
  parsing the client data as JSON: `type` exactly `webauthn.get`, the challenge an exact base64url match, the origin
  exactly the site's, `crossOrigin` false and no `topOrigin`; the authenticator data's relying party hash, user present
  and verified; then the signature over the authenticator data and the client data's hash (ES256 as ASN.1 DER, EdDSA,
  RS256). Ignore the signature counter: synced passkeys send 0. Gotcha in tests: webauthn-authenticator-rs's software
  passkey writes the origin with a trailing `/`, which a browser never does.
- **Where it lives now:** crates/fleetlayer-node/src/secret_put_passkey.rs, plugins/signin/src/workload/puts.rs,
  docs/credentials.md. The guide: approving a specific action with a passkey, checked by someone other than the site.

## Docs drift while features ship: check every command in them against the command line

- **What it is:** a project that ships several features a day (here, from parallel agent sessions) ends up with docs
  that call shipped things "coming soon", name flags that were renamed and describe screens as they were. A sweep on
  7 Dec 2026 changed 68 pages: the phone app was still under Coming soon after its App Store release, the homepage
  called connected fleets "coming next" a release after they shipped, and docs named commands that don't exist
  (`fleetlayer events --subject`).
- **How it was solved:** the test that already checked the skills' `fleetlayer …` commands against clap's definition
  now reads every page under `docs/` too (not the changelog, which names commands as they were). Prose needs a few
  rules so it doesn't cry wolf: a choice (`start|resume`) is checked once per choice, a signed format's header
  (`fleetlayer browser key v1`), the program as a flag's value (`-n fleetlayer`) or a script's argument aren't commands.
  Claims ("planned", "not yet") can't be tested that way, so a sweep checks them against the code and the changelog,
  page by page, with one reader per group of pages.
- **Where it lives now:** `crates/fleetlayer-cli/src/skill_check.rs` (and `fleetlayer-control`'s copy of the test).
  The guide: keeping docs true in a fast-moving project.

## The phone app for someone who isn't building it

- **What it is:** there's no docs page on using Fleetlayer's iPhone app: installing it, signing in to your own fleet
  (the address, the connect link), approving with Face ID, becoming a reader of your own machines' sealed summaries,
  names and transcripts (Settings, then Approve from this phone, then Read sealed sessions here), and what it shows.
  Pages link the App Store and fleetlayer.ai/phone/ instead; `docs/guides/phone-app.md` is for people building it.
- **Where it lives now:** spread across `docs/guides/household-and-company.md`, `docs/envelopes.md`,
  `docs/plane-root.md` and the site's /phone/ page. The guide: Fleetlayer on your phone, from install to approvals.

## Sealing on a fleet several people share: the order of the steps

- **What it is:** for each person's machines to seal their summaries, names and transcripts only to that person, the
  machines' owners must be recorded at the sign-in service before the second person joins, the plane root pinned, and
  the phone made a reader; same-owner sealing then starts by itself. For the dashboard to open sealed conversations it
  needs both the dashboard plugin's `transcript.read` grant and its entry in the policy's `act_for_people`; with only
  one of them it shows "Sealed", which looks like a bug.
- **Where it lives now:** `docs/plugins/summaries.md` (Sealed summaries), `docs/envelopes.md`,
  `docs/guides/household-and-company.md`. The guide: a household fleet, private by default.

## After upgrading Claude Code everywhere: restart the sessions that need it

- **What it is:** a running Claude Code session keeps the version and the MCP tools it started with. Sessions now say
  "Restart needed" with the reason, and `fleetlayer session restart --needed --fleet` (or the dashboard's "Restart
  sessions…" on a machine, or a long press on a machine in the phone app) restarts only those, one at a time, each
  resumed by its session ID in the same tab.
- **Where it lives now:** `docs/guides/day-to-day.md` (Restart sessions to pick up a change), `docs/usage.md`. The
  guide: upgrading the tools under a running fleet.

## Taking back an approval that's held for a long time

- **What it is:** an approval with a long `for:` (leases suggest `for: 365d`) can't be revoked early: there's no revoke
  command or API yet (sc-10504). Until there is, a `deny:` rule matching the payload refuses it from the next lease on.
- **Where it lives now:** `docs/plugins/leases.md` (Approval). The guide: approvals that last, and how to end one.

## Before sealing session names on a running fleet

- **What it is:** with `sealed_names` on, a node can send by name only to nodes whose sealing keys it anchored at the
  sign-in service, and a node anchors another only when it seals secrets to it (a sync bundle, `fleetlayer secrets
  put`). On a fleet where most pairs of machines never exchanged secrets, turning it on quietly breaks sends between
  them: each is refused as "keys aren't anchored". Subscriptions and fallbacks an admin named by tab keep delivering,
  but leave that tab readable on the control plane. Found while getting a home plane ready to switch (sc-10511).
- **How it was solved:** `fleetlayer identity status` lists each other node as anchored, pinned, never sealed to,
  without keys or refused, with why; `fleetlayer identity status --fleet` shows every node's from its `node.status`
  reading; the control plane logs the gaps at start with `sealed_names` on. Since sc-9685 every enrolled node anchors
  every node the fleet lists whose binding at the sign-in service names the keys the plane lists, every ten minutes,
  so the remaining gaps are nodes not enrolled for workload identity. The footgun for anyone designing the same: the
  tempting fix, pinning whatever the plane lists and anchoring later, lets a lying plane choose the keys; pin only
  keys the independent service vouches for, and never change a pin once made.
- **Where it lives now:** `docs/envelopes.md` (Sealed session names), `docs/events.md` (Events nobody hears). The
  guide: a checklist for switching on sealed names (every pair anchored, fallbacks named by session ID).

## Agents building one iOS app in many worktrees: what to share, and what it buys

- **What it is:** each agent works in its own git worktree with its own DerivedData, so every first build there is a
  clean one. Measured on Fleetlayer's phone app (Xcode 27, a Kotlin Multiplatform framework, a few hundred lines of
  Swift and sentry-cocoa as a Swift package), 7 Dec 2026, sc-10536: a fresh worktree's first build took 39 s on a Mac.
  The Kotlin compile already came from Gradle's local build cache (`org.gradle.caching=true`, shared by every worktree
  through `~/.gradle`); the Kotlin framework's link (about 20 s) can't be cached. Xcode's own part was 15 s clean and
  11 to 12 s with Xcode's compilation cache warm from another worktree. In CI the same build spent 2 min 20 s just
  cloning sentry-cocoa.
- **How it was solved:** `COMPILATION_CACHE_ENABLE_CACHING: YES` with `COMPILATION_CACHE_CAS_PATH` set to one folder
  in the home directory (project.yml), so every worktree and DerivedData folder on a machine shares it (about 270 MB
  for this app). In CI neither cache paid, so CI keeps none: the build step takes 210 to 360 s without them (GitHub's
  macOS runners vary that much from run to run) and 200 s with both warm, but restoring and saving the compilation
  cache took about 25 s and the Swift packages' checkouts 56 s (cloning sentry-cocoa took 2 min 20 s in one run,
  less in others). The settings work from project.yml or from the
  `xcodebuild` command line alike (12 s and 267 MB, against 11 s and 296 MB). A remote cache (Xcode's
  `COMPILATION_CACHE_REMOTE_SERVICE_PATH` talks gRPC over a Unix socket to a service such as Tuist's) wasn't worth
  running for a few seconds a build; an app with a lot of Swift is where it pays.
- **Where it lives now:** `apps/mobile/iosApp/project.yml`; why CI keeps no cache for it, in `.github/workflows/mobile.yml`.
  The guide: build caches for a fleet of agents (Gradle, kache for Rust, Xcode), measured before and after.

## Access rules that name single agents, when the coordinator can't read agents' names

- **What it is:** once session names are encrypted end to end, the control plane can't read which session is
  `worker` or `review`, so per-agent message rules (`only: worker@build → review@home`) used to block sealing. Anyone
  building a zero-knowledge router with name-based rules meets the same split: who decides what the router can't read,
  and what keeps the router from feeding that decider stale rules.
- **How it was solved** (sc-10590): the plane reads each pattern by its node part, the permissive way for where it
  sits (allow and only's `to` as every session on the node, deny and only's `who` as none), so it refuses only what the
  policy refuses whatever the tabs are; the receiving node, which opens both tabs from the sealed address, checks the
  rest against rules a plane root admin signed (`fleetlayer plane root sign-rules`), keeping the newest it has seen on
  disk. Where no node checks (older nodes, no pinned root, connected fleets) the plane reads the patterns the other way
  and refuses whatever might be refused. Footguns found on the way: a reply window opened before the node's verdict
  let a refused message's target answer past its `only` list; `except` and groups flip direction by position, so the
  reading has to be per occurrence; whether an allow rule is needed is per tenant; a node that keeps rules has to
  check one message at a time, or two messages carrying different rules race an older set over a newer one; going back
  to fewer rules needs signed empty rules. An exhaustive test over every two-rule policy checks plane + node equals the
  clear decision, and a stateright model the rollback, omission, race and restart cases.
- **Where it lives now:** `docs/envelopes.md` (Rules for single sessions), `docs/internals.md`, `docs/plane-root.md`.
  The guide: per-agent rules on a fleet with sealed names, from signing the rules to pinning the root on every node.

## A live web page behind a reverse proxy: server-sent events that arrive at once

- **What it is:** a page that should show something the moment it happens (a question an agent asked, a request for
  approval) polled every few seconds, and skipped its refresh whenever a text field had focus, so a page someone was
  typing on never updated. Switching to server-sent events brings its own footguns: a proxy that buffers or compresses
  `text/event-stream` holds every event back; an idle stream gets cut by proxies after a minute or so; a restart of the
  server drops the stream and whatever happened meanwhile; and over HTTP/1.1 a browser holds at most six connections
  per site, so a seventh tab hangs.
- **How it was solved:** one watcher per person on the server, shared by their tabs, long-polls the source of truth
  (`/v1/fleet?forms=true&unless=&wait=`, `/v1/events?channel=access&wait=`); the stream sends only counts and a
  version, and the page fetches its view when the version moves. A comment every 15 s keeps the stream open,
  `X-Accel-Buffering: no` and `Cache-Control: no-cache` keep proxies from holding it, `retry: 2000` reconnects within
  seconds, and the first message after a reconnect fetches the view once. The refresh keeps the card being typed in,
  restoring its focus and caret after the swap. A slow poll stays as the fallback.
- **Where it lives now:** `plugins/dashboard/src/live.rs`, `plugins/dashboard/web/dashboard.js` (the live view),
  docs/dashboard.md#live-updates (sc-10659). The guide: live pages for a fleet without polling, and what to check in
  the proxy in front.

## A Gradle build in a memory-capped container dies with signal 9

- **What it is:** a Kotlin Multiplatform build run in `docker run --memory 6g` was killed in most runs ("Gradle build
  daemon disappeared unexpectedly", exit 137), with no compile error. Gradle's heap (`org.gradle.jvmargs=-Xmx4g`) is
  one JVM; the Kotlin compiler's daemon is a second, and by default takes the same heap again, so the two together
  pass the container's cap and the kernel kills one. A bigger build slot doesn't help: the cap is the container's.
- **How it was solved:** the compiler's daemon is capped where the container runs
  (`-Pkotlin.daemon.jvmargs=-Xmx2g`), and the container gets 8g: both heaps plus the JVMs' own memory. Three full
  runs with `--rerun-tasks` passed where seven of nine had been killed.
- **Where it lives now:** `apps/mobile/scripts/kmp.sh`, `scripts/on-dev` (the `kmp` command) (sc-10685). The guide:
  sizing a JVM build's container, counting every JVM it starts.

## A count on a web app's tab icon that stays current in the background

- **What it is:** showing how many things wait for someone (questions, approvals, unread mail) on a browser tab's
  icon, Gmail-style, so a pinned tab tells them when an agent needs them. Three footguns: a page's live view usually
  pauses while the tab is hidden, which is exactly when the badge matters; a Content Security Policy without
  `img-src data:` keeps a canvas-drawn favicon from showing in Firefox; and an SVG icon with only a `viewBox` has no
  size to draw on a canvas in some browsers.
- **How it was solved:** `@fleetlayer/tab-badge` (`crates/fleetlayer-tab-badge`, moved from Quietdeck) draws the
  badge on a canvas, centred on the figures' ink, and sets the icon and title. The dashboard puts the count in the
  served page (title and `data-waiting`) and updates it from the live stream's counts (server-sent events), which
  stay open while the tab is hidden, where the view itself stops refreshing; pages without a live view open the
  stream for the counts alone. The CSP gained `data:` for images; the icon got `width` and `height`.
- **Where it lives now:** the crate's README, `plugins/dashboard/web/dashboard.js`, docs/dashboard.md (Questions).
  The guide: a pinned tab as a notification channel for a fleet of agents, and sharing one small browser module
  between Rust services and a Vite app without npm publishing (include_str! plus a pnpm git dependency with `path:`).

## Moving a running Claude Code session to another model without changing the default

- **What it is:** a person runs low on one model's limits and wants to move running sessions to another (sc-10674).
  The obvious way, typing `/model opus` into the session, switches at once with no menu, and also saves Opus as the
  default for every new session on the machine ("Set model to Opus 5.5 and saved as your default for new sessions",
  Claude Code 2.1.337): a test of it on a scratch session changed the model every later session started on, until it
  was put back. Restarting with `--resume <id> --model` leaves the default alone but loses what the session had
  running and can stop at "Resume this conversation?".
- **How it was solved:** the `/model` menu has a key for one session (`s`, "use this session only"). The node opens
  the menu, moves the cursor to the model's row, reads the menu back, presses `s`, and confirms Claude Code's own
  "Switch model?" (asked only while the conversation is cached). It works mid-turn. Each session's current model
  comes from the `PostModelSwitch` and `SessionStart` hooks, with the transcript's replies for sessions the hooks
  haven't spoken of; `PreModelSwitch` fires for rows the cursor only passes, so it's no use. Only a signed-in person
  can ask for a change.
- **Where it lives now:** `docs/guides/driving-claude-code.md` (Changing a session's model), `docs/protocol.md`
  (Changing its model), `crates/fleetlayer-node/src/act/model.rs`, `plugins/claude-code/src/model.rs`.
  Written: `docs/guides/driving-claude-code.md`.

## A scratch agent session started from an agent's shell takes over its tab

- **What it is:** an agent testing against a harness starts a second Claude Code session from its own shell (in a
  separate tmux server, or `claude -p` from a script). The child inherits the shell's `HERDR_PANE_ID`, `HERDR_TAB_ID`
  and the other `HERDR_*` variables, so its hooks report it as the pane's session: the tab's session ID changes to
  the scratch session's, messages to the tab fail ("no channel"), and whoever looks after the fleet sees a tab whose
  session seems to have died (7 Dec 2026: a coordinator closed the real session and resumed the scratch one).
- **How it was solved:** start scratch sessions with the tab's identity unset (`env -u HERDR_PANE_ID -u HERDR_TAB_ID
  -u HERDR_WORKSPACE_ID -u HERDR_ENV -u HERDR_SOCKET_PATH claude …`, and the same for `FLEETLAYER_*` session
  variables), or in a tab of their own with `fleetlayer session start`. The product side (a session reported for a
  pane whose own session still runs is a nested one, never the pane's) is open as sc-10686.
- **Where it lives now:** here. The guide: testing against a live harness without disturbing your own session.

## A merge queue for a fleet of agents that all push as one account

- **What it is:** a dozen agent sessions push to main as their owner's GitHub account. Each tests its own change, but
  not on top of what the others pushed a minute earlier, so main broke three times in one day (a clippy error, a
  file-length cap that then failed everyone's pre-push hook, a flaky test). A red main hides every other session's
  results and stops a fleet that deploys each green commit. Branch protection alone doesn't help: the agents are the
  owner, and an owner bypasses it by default.
- **How it was solved:** a repository ruleset on main with pull requests required (no approvals), a merge queue
  (squash, every entry must pass), required checks, linear history, and an empty bypass list, so the owner's pushes
  are refused like anyone's. Agents open a pull request, run `gh pr merge --auto`, and subscribe to the branch's events
  (`fleetlayer subscribe ci --branch`) instead of polling. What had to change first, in this order:
  - *The changelog.* Every change added an entry at the top of one file, so any two queued pull requests conflicted.
    One small file per change in `docs/changelog.d/`, stitched at build time and folded into the changelog at a
    release, with a lint that refuses an entry in the old place.
  - *The workflows.* A required check must report for every pull request and for every `merge_group` event. A
    workflow with a `paths:` filter never reports for a docs-only change, and its check waits for ever: drop the
    filter on pull requests, add a first job that works out whether the change has code, and let the other jobs skip.
    GitHub counts a skipped job as passed, also when it was skipped because the job it needs failed, so require one
    last job that runs `if: always()` and fails unless the path job succeeded and every other job passed or was
    skipped. Requiring that one job also means a new job needs no change to the ruleset.
  - *The instructions.* Everything that told agents to push to main, and what they do when the queue drops their
    pull request.
- **Try it on a scratch branch first.** The same ruleset with `conditions.ref_name.include` set to a throwaway
  branch gives a real queue that touches nobody: pull requests into it showed that a green required check merges, that
  one failing only in the merge group is removed (`failed_checks`) and the branch doesn't move, that the commit that
  lands is the very commit the group tested, and that queueing a pull request which edits workflow files needs no
  `workflow` scope on the agents' token (a plain `gh pr merge` of one does, when the merge itself has to write a
  workflow file that exists in no pushed commit: a branch behind a base that changed the same file).
- **Checks that fail for no change's fault don't belong in a required job.** A dependency advisory published that day
  failed the lint job on every branch at once. Required, with no bypass, it would have stopped every merge until the
  bump landed: advisories went into a job of their own that still turns main red and still runs daily.
- **Footguns:** a squash makes the pull request's title and description the commit message (set the repository's
  squash defaults to title and description, and tell agents to write them as a commit message). Agents must start
  the next change from a fresh main, since a branch that keeps going conflicts with its own squashed commit. A
  release tag goes on the commit the pull request became, never on the branch's commit. Workflows on `push` to main
  and on `workflow_run` still fire when the queue merges. With no bypass, a broken required check blocks everyone:
  keep the command that disables the ruleset (`enforcement: disabled`) where the coordinator finds it. `gh pr merge`
  needs the repository's "allow auto-merge" setting: while any check is still running it asks for auto-merge. A
  pull request stacked on another conflicts once the first is squashed. GitHub sends `dequeued` for a merge too, and
  the removal comes from a bot account, so a subscription that skips bots never hears it. Tell every
  running session and the deployer before turning it on: it breaks each session's next push.
- **Where it lives now:** `AGENTS.md` (Git), `.github/workflows/ci.yml` (`changes`, `required`),
  `site/scripts/changelog.mjs`, the `fleetlayer-practices` skill. The guide: a merge queue for agents that share one
  GitHub account.

## Joining a control plane someone else runs

- **What it is:** a node linked to a hosted plane (or any plane run by someone you don't fully trust) believes that
  plane's decisions unless told otherwise, so the plane could rewrite every agent's instructions, run a role window's
  hook or move the node for good (sc-10787).
- **How it was solved:** `untrusted: true` in node.yaml's `control:` block, written by `fleetlayer up --join <url>
  --token-file <file> --untrusted`, and the default for addresses under fleetlayer.cloud. A plane on a custom domain
  needs the flag: the setting counts, never the address. Refusals show in `fleetlayer status` for a day.
- **Where it lives now:** docs/access-control.md (What an untrusted control plane can't make a node do). The guide:
  joining a hosted plane, and what changes on your machines when you do.

## Giving each of many hosted control planes its own certificate, with nothing in front able to read it

A control plane behind an ingress that ends TLS lets the ingress read node tokens and every link. Wanted: each plane
holds its own key, and the ingress only routes by name (SNI passthrough). Solved (sc-10767): `fleetlayer-control` gets
its certificate itself with TLS-ALPN-01 (`tls:` in control.yaml, `crates/fleetlayer-tls`). Where it lives:
`docs/tls.md`. Footguns found choosing it, each handled there:
- DNS-01 needs a DNS token, and Cloudflare's can't be narrowed below a zone: every plane holding one could rewrite
  every record. HTTP-01 needs port 80 routed too. TLS-ALPN-01 rides the same passthrough route as the traffic.
- Let's Encrypt allows 50 new certificates per registered domain per week; ARI renewals are exempt from every limit,
  so renew through ARI, and a moved plane that lost its key orders with `replaces` (counted as a renewal).
- Let's Encrypt allows 10 new accounts per IPv4 address per 3 hours with no overrides: one account per plane, all
  leaving through a few node addresses, stalls a burst of sign-ups. A shared account key would let any plane revoke
  every other plane's certificate, so it's one account each, with IPv6 egress (500 per /48) or accounts made ahead.
- rustls-acme (0.15) has neither ARI nor external account binding (needed for a second CA such as Google Trust
  Services or ZeroSSL), so it's instant-acme plus a small resolver of our own.
- Keep the private key out of anything replicated: a database replica or backup holding it could serve the names
  without a trace in certificate transparency.
- The resolver must answer only the plane's own names, compared whole: no default certificate for an unknown or
  missing SNI, and a connection that negotiated `acme-tls/1` is closed after the handshake.
To write: running Fleetlayer's control plane behind Traefik's TCP passthrough on k3s.
