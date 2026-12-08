- **A pool request that leaves members out no longer waits for them** (leases plugin). A request made with
  `--exclude` waited in a free higher-tier member's line for as long as a lower-tier member it had left out was free,
  so builds sat behind empty machines. A place now yields only to a lower-tier member the same request also waits in.
- **The dashboard shows questions and approvals the moment they're asked** (sc-10659; Nathan, 7 Dec 2026: "can you do
  SSE to get those questions on there instantly? same for approvals"). Each open page holds a server-sent events
  stream (`GET /_/live`); one watcher per person waits on the control plane as them, and the page fetches its view as
  soon as a question or request is asked, answered or withdrawn. A card you're typing in keeps its text, cursor and
  focus while new ones arrive (it used to stop refreshing altogether while a field had focus). After a restart the page
  reconnects within seconds and catches up once; it falls back to fetching every five seconds while the stream is down.
  The sidebar counts questions and approvals, and pages get a `fleetlayer:counts` event (`{questions, approvals}`).
  `GET /v1/fleet` takes `forms=true`, `unless` and `wait` from any reader, not only a device
  ([Dashboard: live updates](dashboard.md#live-updates)).
- **Move a running session to another model, from the dashboard and the phone's API** (sc-10674). For when one
  model's limits run low and another has plenty left. Every Claude Code session now says which model it's on
  (`meta.model`: `{name, id?, value?}`), in the dashboard beside its status and in `fleetlayer sessions --raw`, and
  it follows a change made in its terminal: the plugin hears a new session's model and every change from Claude
  Code's `SessionStart` and `PostModelSwitch` hooks, and reads the rest from the transcript. `POST /v1/sessions/model`
  `{to, model}` moves a session to one of its `capabilities.model.models`, while it's idle or working, for that
  session only. The node drives Claude Code's own model menu and presses its "this session only" key, because
  `/model opus` typed as a line saves Opus as the default for every new session on the machine. It confirms Claude
  Code's "Switch model?" and leaves anything else it asks for you. Only a signed-in person can change a model
  (your `attach`): no agent, plugin or service can, whatever the rules allow. The dashboard's session page has it
  under Details, Model; the phone's menu comes with the app (sc-10673). A session Fleetlayer later closes and
  resumes itself (a restart, an account move) comes back on the model you chose, since Claude Code resumes on the
  default otherwise.
- **Slash commands come from each harness, and you can run them from the dashboard** (sc-10674). A session's
  `capabilities.commandList` names the slash commands that can be typed into it, with a few words on each: the ones
  its harness runs with no arguments and without opening a menu in its terminal (Claude Code: `/compact`, `/clear`).
  `POST /v1/sessions/command` `{to, command}` runs one as you (your `attach`); the dashboard's session page has them
  under Details, Commands. `session_commands:` in node.yaml is now unset by default (each harness's own list) and
  replaces the list when you set it; `fleetlayer session command` takes the same list. New Session's Model menu
  offers `fable` too.
- **`browser_focus` shows the tab your navigation opened, when you send both at once** (sc-10647). Claude Code sends
  a turn's tool calls together and Playwright MCP runs them concurrently, so a `browser_focus` sent with a
  `browser_navigate` could reach Chrome before the navigation chose its tab: an earlier `about:blank` tab came to the
  front and the page stayed behind it. `browser_focus` and `browser_fill_secret` now wait (up to 30 seconds) for the
  session's browser calls sent before them, and act in the tab those calls left current.
- **Good news no longer shows in red on the sign-in pages** (Nathan, 7 Dec). Recording machines' owners said
  "Recorded 6." in red, like an error, and putting a secret said "… is on … now." in red too: the pages' message line
  had one look, an error's. Every message on Fleetlayer's pages now names its kind (success, info, warning or error),
  each with its own colour, and the page checks every service's tests run fail a message that names none.
- **A commit's summary no longer ends while another of its runs is queued** (sc-10651). An endpoint dropped deliveries
  past 120 a minute, and one GitHub organisation's webhook sent 314 in a busy minute, so a CI run's `requested` was
  lost and the summary said "passed: Audit" with CI still queued. An endpoint with a signing secret now takes 2,000 a
  minute, and never drops a CI run's own event from its sender.
- **`fleetlayer subscribe ci --commit` follows a CircleCI pipeline past its setup workflow** (sc-10612). With dynamic
  config, the subscription settled on the setup workflow's result and sent its summary 15 minutes later, before the
  workflows it continued into had finished, so sessions went back to polling CircleCI. A setup workflow that succeeds
  (named `setup`, `setup-workflow` and the like) now leaves the commit waiting its whole `--within` for the continued
  workflows, and the summary names them all. CircleCI's workflow events now carry `pipelineId`. A CircleCI workflow
  that was `canceled` (CircleCI's spelling) is named as cancelled in the summary, no longer as passed, and one that
  was `not_run` as skipped.
- **A page's chat works on a phone** (sc-10566, Nathan, 7 Dec: "the pages chat view on mobile is really bad"). It
  stays as tall as what's visible, so iOS Safari's keyboard no longer covers its box; the thread keeps its newest
  message in view as the keyboard opens and the box grows; tapping the box no longer zooms the page in (16-pixel text
  on touch screens); Chat about this opens the chat with the quote instead of a box under the selection; buttons are
  44 pixels; the bar keeps the page's title, with icon buttons (Sign out too). The Screenshots workflow runs the
  chat's flows on an iPhone in WebKit and an Android phone in Chromium and sends them to VisualCI.
- **Cmd+Enter (Ctrl+Enter) sends the answer you're typing on the dashboard's Questions page** (Nathan, 7 Dec).
- **Questions in Claude Code's terminal** (sc-10596). A Claude Code plugin, installed with the skills, shows the
  question this session asked as a card above the prompt (options on number keys, your own words), with a line under
  it, "N questions waiting in other sessions", that opens them by session to answer in place. It updates live: the new
  `fleetlayer ask pending --follow --json` waits on the control plane for a change instead of polling. An answer goes
  with `fleetlayer ask answer`, as from that terminal's session (checked as its `message` on the asking one), and the
  agent hears it was "answered by alice from the terminal of api@laptop". `link/fleet` takes `forms`, `unless` and
  `wait`, and `link/form_answer` is new. [Questions in Claude Code's terminal](plugins/claude-code-terminal.md).
- **`fleetlayer secrets link op://vault/item/field` prints a link that opens a 1Password item in the 1Password app**
  (sc-10615, Nathan, 7 Dec), on a Mac or a phone, for asking the person to paste a secret into it. The item is made
  first when it's missing (a Secure Note, its field holding a placeholder), with the machine's own `op`, signed in as a
  service account or as the person. The skills now tell agents to put that link, the vault, the item and the field in
  every request to paste a secret.
- **The dashboard's Questions page is shorter and quicker to answer** (Nathan, 7 Dec): no "It has a question for you" heading, web addresses in a question are links, Send shows a spinner and the card goes the moment it's sent (the nav count drops with it), and a failed send says why and turns the button into "Send again". The sign-in service's links page has buttons for "Your passkeys" and back to the account.
- **An answer on the dashboard's Questions page goes at once** (Nathan, 7 Dec: "it took a really really long time to
  send my latest answer"). The page stops refreshing while you pick an answer, so by the time you pressed Send the
  dashboard read the whole fleet again (ten calls to the control plane, some taking seconds under load) before passing
  the answer on, and a refresh in progress for anyone held up everyone's. An answer, a say, a prompt's answer and Esc
  now go on what the page showed, up to a minute old, while it still shows that question or prompt; the node checks
  the answer against the session anyway. The dashboard, the control plane, the node and the questions plugin log how
  long their part of an answer took (`check_ms`, `plane_ms`, `total_ms`, `plugin_ms`, `ms`).
- **The dashboard's tab shows what waits for you** (Nathan, 7 Dec): the number of questions, prompts and approvals
  you can answer there, on the tab's icon (a white badge, as Gmail shows unread mail) and in its title, on every page,
  kept current in the background. The badge is a new open-source module, `@fleetlayer/tab-badge`
  (`crates/fleetlayer-tab-badge`), moved from Quietdeck, which now uses it too.
- **The AI auth hub's sign-in step has a copy button for the account's address** (Nathan, 7 Dec), for pasting into Claude's sign-in page, and no full stop after it.
- **The phone changes a session's model** (sc-10673). A session's menu names the model it's on and lists the ones
  its machine offers; choosing one moves that session to it, as you, in a few seconds, also while it's working. A
  refusal says why (it's waiting on a prompt, unsent text in its input box). Shown for sessions whose node offers it.
- **The phone finds out whether a message went** (sc-10645). A message whose link dropped mid-say no longer stops at
  "it may or may not have been sent": the phone tries the same ID again, and the control plane asks its machine how
  the first try ended, so it's shown as sent or typed now, once. While the machine is offline it says "Checking
  whether it went" and asks again once it's back. Only a message the machine can't account for still asks you.
- **The phone's Send a secret shows how it went.** The screen no longer goes black while Face ID approves the
  secret: the form stays with a "Sending to …" notice and closes once the machine has it (the chat shows it arrived),
  and a refusal names the check that failed, in red, with the form kept to send again. The notices
  use the web pages' four kinds and colours (success, info, warning, error). (sc-10610)
- **A message cut off by a dropped connection is settled, not left "may or may not have been sent"** (sc-10593). When
  a machine's link to the control plane closed while one of your messages was on its way, the control plane couldn't
  tell whether it had been typed, and the phone said so for good, even for a message the machine never got. Machines
  now keep each message they were given and how it went, and the control plane asks when you try the message again
  and when the machine reconnects: one that never arrived is sent on the retry, one that was typed shows as sent.
  Machines on an older release leave it unknown, as before.
- **The phone no longer calls a machine offline while the control plane restarts.** A deploy of the control plane
  answers every request with 503 for a few seconds, and the phone read any 503 as "its machine is offline", beside the
  machine's green dot. Only the control plane's own "node … is offline" (-32010) means that now; any other 503 is no
  answer yet, and the message is tried again.
- **Message rules for single sessions work with names sealed** (sc-10590). A `deny`, `only` or `allow` rule for
  `message` that names tabs (`worker@build`) no longer stops names being sealed: the control plane checks the nodes it
  names, and the node each message goes to, which reads both tabs from the sealed address, checks the rest before
  delivering. An admin signs the rules on an admin device of the plane root (`fleetlayer plane root sign-rules --url …
  --policy policy.yaml`) before `acl apply`; nodes check the signature against the root their user pinned and keep the
  newest rules they've seen, so the plane can't change, drop or roll them back. Where a node can't check (an older
  node, no root pinned, a connected fleet) the plane refuses whatever the rule might refuse. A reply window now opens
  only once the receiving node takes the message. Checked by a test over every small policy and a new model on the
  [internals](internals.md#rules-for-single-sessions-the-node-checks-what-the-control-plane-cant-read) page.
- **Answer agents' questions on the dashboard** (sc-10503). A Questions page, under Sessions with the number waiting,
  lists every question for you: those agents asked with `fleetlayer ask`, and sessions stopped on a prompt. Answer in
  place, as on the phone (the recommended option chosen to start with, your own words, Send), or open the session;
  what you answered in the last day is under Answered recently. A session's page shows its questions above the message
  box, and Sessions marks a session that has one. Answers go through `POST /v1/sessions/form-answer` as you.
  The phone now says "The question changed. Look again and answer." where it showed the plugin's bare reason
  ("changed") for an answer to a question the agent had replaced.
- **The phone's chat takes 10,000 characters, and never cuts a message short** (sc-10555). From 9,000 the count shows
  above the message box; past the limit it says so, and Send as a file moves the message into a .txt file. A paste
  that would take it past the limit goes as `pasted-text-<date>-<time>.txt` instead of into the box.
- **A page's chat takes pictures and files, and messages up to 10,000 characters** (sc-10554). The paperclip beside
  the box attaches pictures and files, as do pasting and dropping, with previews to take back before sending; they
  reach the agent the way the phone's and the dashboard's do. From 9,000 characters a banner above the box counts up to
  the limit. Past it, Send waits and the banner offers to send the text as a file. Nothing is cut short any more: a
  paste that would go past the limit is attached as `pasted-text-<date>-<time>.txt`. What a person says in a session,
  from any app, may now be 12,000 characters (48,000 bytes) in up to 400 lines, up from 8,000 bytes in 200, so a
  page's chat has room for its place and quote in front of 10,000 characters of the person's own. The control plane
  takes pictures and files from the pages service's `speak` token, only from a page's chat.
- **A question at the bottom of a chat folds away to answer later** (sc-10514). The chevron at the top of a question's
  card, or of a blocked session's prompt, folds it to one line saying what it asks; the chat and the message box carry
  on, and a tap on the line opens it again.
- **The phone no longer flashes "offline" while a machine relinks** (sc-10532). A deploy of the control plane unlinks
  every node for a few seconds; the chat said "<machine> is offline" each time. A node counts as offline only once it's
  been away a while (30 seconds after its link ended, and at least 10 seconds after the phone first saw it unlinked); before that
  the chat says Reconnecting…, and the Sessions list's Offline section leaves it out.
- **The phone says plainly why a message hasn't gone, and one stuck message no longer stops the rest** (sc-10512).
  A message to a machine that's offline says so at once, with how long it's been offline, and that it goes once the
  machine is back. A say whose machine didn't answer in time showed as failed with only Delete, and every message after
  it waited behind it with "Send this first"; it now reads "Its machine didn't answer in time: it may or may not have
  been sent" with Send again, and the messages after it go. Only a message held in the session's input box keeps the
  rest waiting. The share sheet's waiting state is called Queued.
- **The dashboard names shared tools as tools.** Machines' Shared tools list called each tool "the session “browser” on laptop" and ran its allowed callers together into one garbled name; it now reads "the browser tool on laptop", with each caller in plain words ("every session on workers").
- **The phone app selects text the usual way, and addresses are links** (sc-10509, sc-10515). A long press on a
  message starts a selection in place with handles and the system's Copy menu, instead of a Copy / Select Text menu
  and a sheet. A question's text can be selected too, and `https://` addresses in messages and questions open with a
  tap.
- **See which nodes anchored which before sealing names** (sc-10511). With session names sealed, a node can send by
  name only to nodes whose sealing keys it anchored at the sign-in service, and it anchors a node only when it seals
  secrets to it. `fleetlayer identity status` now lists every other node with whether this one anchored it (and why
  not), `fleetlayer identity status --fleet` shows every node's from the new `anchoring` part of its `node.status`
  reading, and a control plane started with `sealed_names` logs each node with gaps. Subscriptions and fallbacks an
  admin set by `<tab>@<node>` were checked: they still deliver with names sealed (docs/envelopes.md).
- **Every node anchors every other node the sign-in service vouches for** (first half of sc-9685). A node enrolled
  for workload identity now checks each node the fleet lists at the sign-in service every ten minutes, and anchors it
  when its binding there names the keys the control plane lists, without waiting to seal a secret to it. So with
  session names sealed, sends by name reach every enrolled node, and each node's sealed summaries reach its owner's
  other machines. A node is never pinned on the plane's word alone: a plane listing other keys than the binding pins
  and refuses nothing, and a node already pinned keeps its keys (anchored if the binding names them, refused if it
  names others, as before). A node anchored this way still proves its post-quantum key before any secret goes to it.
  `fleetlayer identity status` says why a node isn't anchored yet, and the heartbeat fails when these checks haven't
  completed for two hours.
- **A machine that goes to sleep shows offline within seconds of a send to it, not two minutes.** A Mac that slept
  (a 16-second power cut moved it to battery, whose setting slept it, and it stayed asleep on AC) kept showing online
  for up to two minutes after each sleep, while sends to its sessions timed out after 35 seconds with "may or may not
  have been sent". The control plane now pings each node every 15 seconds and drops it after two missed pings (within
  50 seconds), and when any request to a node goes unanswered it pings at once and drops the link if that goes
  unanswered too, so the next send is told the machine is offline. The node sends its own WebSocket ping every
  15 seconds and drops a link it has heard nothing on for 45 seconds (was 100), which also keeps a proxy's idle timeout
  away from a quiet link. A node's `lastSeenAt` is now also written when its link ends, so a client can tell a node
  that just unlinked (a deploy's restart) from one that's been gone a while. Either side works with the other's older
  release.

- **A corrupt transcript index rebuilds itself** (sc-10494). A node whose `transcript-index.db` SQLite found corrupt
  failed every round until someone moved the file by hand. Now the node moves it aside as `transcript-index.corrupt.db`
  (one copy, kept seven days), builds it again from the transcripts, says so once in its log and in the status
  reading's `transcriptIndex.repaired`, and calls it a problem only if it goes corrupt again within a day. Searches scan
  the transcripts while it rebuilds.
- **Release and Cancel on the dashboard's Leases page** (sc-10266). The holder's owner, or an admin, ends a held lease
  or cancels a waiting one from its row; the holder is told who ended it (`ended_by_person`). The page gets each
  lease's payload and reason from the leases plugin as the person looking, so another person's lease shows what it
  claims only to someone who may read the holder's session. Built on a new way for a signed-in person to call a plugin:
  `POST /v1/plugins/call`, audited as `call` on `plugin:<name>@<node>`, passed to plugins that list the method in a
  new `people` role (`_fleetlayer.dev/person/call`), and decided by the plugin with the access policy. Both the control
  plane and the plugin's node need this release (link capability `plugin-call`); the dashboard needs its delegate
  token for either.

- **A message to a session on another machine is sealed whole (sc-10391).** With sealed names on, the sending
  machine seals the message's words with its address to the target machine, so the control plane passes them on
  without reading them, and can't swap them. A start's first prompt (a handoff's note included) is sealed the same
  way, and the session's machine frames it as the control plane says (outside data, a team's session); an approval of the start says the first message is sealed and can't be shown there, and is bound to it. A control plane keeps nothing of what people say to the sessions of a
  machine that seals its transcripts. Every machine should run this release before sealed names are switched on:
  an older machine shows a sealed message's words as empty.

- **A sealed machine's conversations name who said what, and a finished child's notice quotes it again
  (sc-10441).** The session's own machine now keeps who the control plane named in front of each person's message
  and fills in `speaker` itself, inside the seal, so the phone shows the name on a sealed timeline too. A parent
  session's notice that its child finished quotes the child's last message again when the child's machine seals: the
  parent's own machine reads it, as the parent, and opens it.

- **The dashboard reads sealed conversations through its own node (sc-10439).** A machine that seals its transcripts
  seals each page to the dashboard's node when the person signed in may read it and both machines have the same owner,
  so its conversations and search hits show on the dashboard instead of as sealed. Give the dashboard plugin the
  `transcript.read` grant and name it in the policy's new `act_for_people` (`["plugin:dashboard@<node>"]`, one plugin
  on one node each). Each read is decided as the person's own and audited as the dashboard reading for them. A machine
  that seals now refuses a delegate token's reads outright. Until both settings are there the dashboard reads with its
  delegate token as before.

- **Put a secret from any browser, signed with your passkey (sc-10117).** The dashboard's Machines page links to a
  form on your sign-in service that seals a secret in the browser to one of your machines' own keys and signs it with
  your passkey; the machine checks the passkey's assertion itself against the key the sign-in service serves, and the
  control plane passes on ciphertext only ([credentials](credentials.md)). Needs the machine enrolled for workload
  identity, and the control plane, the sign-in service and the machine all on this release.
- **The phone offers Send anyway for a message it already counted as sent (sc-10460).** When Claude Code puts one of
  your messages back in its input box after the phone saw it go through, or a message you sent from another device is
  held there, the session's chat shows it above the box with Send anyway and Clear, rather than only a Clear for
  unknown text. Your later messages wait until one of them is done.

- **Sessions say when they need a restart (sc-10469).** A running session's meta lists why it should be restarted to
  pick up a change (`restartNeeded`): Claude Code's plugin says when a newer Claude Code is installed than the one it
  runs, and the node says when Fleetlayer's MCP tools changed since the session started (a session keeps the tools it
  listed at start). The dashboard marks such a session "Restart needed" and names the reasons beside Restart, and the
  phone's menu says "Restart (update waiting)". `fleetlayer session restart --needed` rolls through just those, and
  `--on` takes a pattern or a list of nodes (`--on 'agents-*'`).

- **Restart a node's sessions from the dashboard or your phone (sc-10469).** In Machines, "Restart sessions…" under a
  node restarts all its Claude Code and Codex sessions, or just the ones that need it, one at a time as you; on the
  phone, a long press on a node's heading (grouped by node) does the same after asking. The row and the heading say
  how far it has got. Through the control plane's new `POST /v1/nodes/restart`. From the command line,
  `fleetlayer session restart --parallel 4` restarts four at once.

- **A person's phone shows her own sessions' names (sc-10403).** A machine now seals each session's names (its
  sealed directory entry) to the same readers as its summaries: its owner's machines, her own devices as she recorded
  them at the sign-in service, and the admins' devices on the admins' machines. The phone app names its sealing key
  when it asks for the fleet (`GET /v1/fleet?reader=<kid>`), and the plane passes on the entries sealed to it, so
  another person's names never reach it and nobody's phone downloads entries it can't open.
- **The phone app can open sealed session names (sc-10459).** A machine that seals its sessions' names puts each
  session's tab, title and folder in a sealed entry; the phone, once it's a reader, opens them with a node's checks
  (the machine's key from the sign-in service, never an older entry after a newer) and shows no name the plane put in
  the clear beside them. Machines seal the entries to phones, and the plane passes them on, from sc-10403.
- **The phone app opens sealed conversations (sc-10392).** A machine that seals its transcripts to its owner's devices
  (`transcripts: {sealed: true}`) can now be read from the owner's phone once the phone is a reader: conversations, subagents,
  records, images and search hits open with the same checks a node makes, the machine's key taken from the sign-in
  service. Turn sealing on for a machine once its owner's phone is a reader.
- **One CI summary per commit (sc-10358).** `fleetlayer subscribe ci --commit` still sends a failure the moment it
  happens, but gathers the rest into one message once every workflow for the commit has finished: what passed, what
  failed, and what was cancelled, with the newer push that took over and the command to follow it. Skipped runs, and
  a run its own workflow replaced, aren't messages. Subscribing again shows the results so far in the command's
  output instead of sending them again. `--each` keeps one message per result ([CI results](guides/ci-results.md)).
- **`ask` is an MCP tool (sc-10149).** Fleetlayer's MCP server offers `ask`, which does what `fleetlayer ask` does: one
  question from its fields, or up to four as a form, answered with the question's ID, the answer arriving as a
  message. Agents without a shell can ask without stopping too ([MCP](mcp.md), [questions](plugins/questions.md)).
- **A message Claude Code puts back in its input box is held for you, never lost (sc-10445).** On 7 Dec a long
  message from the phone went in, Claude Code queued it, then put it back in the input box unanswered, and nothing
  noticed: the session sat idle with it there, and the phone could only offer Clear. The node now recognises its own
  say put back there (its text letter for letter, or its first line and the pill of exactly its other lines) and
  holds it as that message, when it saw that message in Claude Code's queue in the last three minutes (not one
  recalled from the prompt history after its answer): the session lists it (`leftSays`), Send anyway enters it (the control plane no longer
  refuses it as delivered while the node holds it), and a retry of it presses Enter. A newer message never sends it
  first, and text typed in the terminal is never claimed. A stop no longer clears a message of yours that was queued
  behind the stopped turn, or an older one, that came back in the box: that one is held too; only the stopped turn's
  own message, which is in the transcript, is cleared.
- **A refused Clear or Stop in the phone's chat says why (sc-10409).** The node's own reason ("… is waiting on a
  prompt: answer it first, so nothing was cleared") replaces "It can't be cleared right now."
- **The phone adds itself as a reader of your own machines (sc-10382).** Once a phone's approver key counts, it offers
  to add its key at the fleet's sign-in service, signed by that approver key and confirmed there with your passkey, so
  your machines seal summaries to it. The sign-in page and the app show the same short fingerprint.
- **Transcripts can be sealed to their reader (sc-10323, step 2).** With `transcripts: {sealed: true}` in node.yaml, a
  node seals every transcript page and search hit to the one reader that asked, for that one request: the asking
  node's anchored key, or the owner's devices recorded at the sign-in service. The control plane carries only
  ciphertext, and can't replay or swap pages. Every node now sends a nonce with its reads and searches and opens what
  comes back; the person routes pass sealed pages on as `{sessionId, format, sealed}`. Off by default: turn it on for
  a machine once its owner's app opens sealed pages ([envelopes](envelopes.md#sealed-transcripts)).

- **The share sheet never strands a message (sc-10411, sc-10412).** A long message held in the session's input box
  (its first line shown as a pasted block) says **Held** and offers **Send Anyway**, instead of "Not Sent". Send again
  goes under the same message ID, so a message is never typed twice; a try with no answer can be left to the app after
  eight seconds; and text that couldn't be sent becomes that session's draft in the app. The message box is iOS's own
  text view, so long messages type without lag, and Send hides the keyboard first (sc-10156, sc-10157). The sheet shows
  at once while a photo is still being read (sc-10154), and its suggestions in the top row carry the session's picture,
  icon or initials instead of a grey circle (sc-10155).
- **A person's phone reads her own machines' summaries (sc-10321, sign-in side).** The sign-in service records each
  person's devices as readers: the phone signs its sealing key with its approver key and she confirms it with her
  passkey on `/account/devices/add`, lists or removes them on `/account/devices` (an admin can remove one, never add
  one), and her own machines, and only hers, ask for them with a signed `/workload/devices`. The app's part comes next.
- **Record older machines' owners in one go (sc-10377).** The sign-in service's `/workload/owners` lists the nodes
  confirmed before owners were recorded, each with the owner the control plane names now, and records the ones left checked with
  one passkey step, so same-owner sealing can start without enrolling every machine again. A node enrolled again since
  its key was confirmed is left for its own confirm.
- **Send a secret from the phone to an agent's machine (sc-10401).** A session's menu has **Send a secret** on the
  person's own machines: a name, the secret and the variable `fleetlayer secrets run` sets, signed with Face ID or a
  fingerprint by the phone's approver key and sealed on the phone to the machine's two keys, so the control plane
  carries only ciphertext. The phone checks the machine's keys at the fleet's sign-in service against the key a person
  confirmed there, and the node's receipt against what it sent. The session is told it's there, never the value, and
  nothing typed is kept. Android, and the iPhone from iOS 26 (CryptoKit's post-quantum HPKE seals it there).
- **"What is Fleetlayer?", a page for someone you invite.** [What is Fleetlayer?](what-is-fleetlayer.md) explains it
  twice, in two tabs: **Standard** for someone a family member or colleague just invited (what agents can do for them,
  what stays private, and what to do next: a passkey, the phone app, a first chat), and **Technical** for the person
  setting it up. The tabs work without JavaScript, remember the reader's choice, and both versions are in the page's
  Markdown copy and llms.txt. After someone makes their passkey from an invite, the sign-in service now welcomes them
  and links to it, and so do the invite page and the page for joining with an account you already have.
- **A rollback within the day no longer restarts it (sc-10394).** On the node link and the peer link, a pin followed
  down by a rollback keeps the time its version was first agreed, and a plain peer hello within the day keeps the pin,
  so a side that rolls back again and again can't keep a pin from ever settling. A peer rolled back on purpose after its pin settled
  links again after `fleetlayer-control peer unpin <name>`, which the refusal now names.
- **A shared tool's server moves to the new program after an update (sc-10362).** The tool keeper notices a server
  whose program was replaced or removed since it started. It stops one no connection has, and the node no longer takes
  one back after its restart or keeps one for a caller who left, so the caller's next connection starts the new
  program. Before, a caller that reconnected within its keep window kept an old server through every update. A server
  still on a replaced program after 6 hours turns the node's health red.
- **An agent's question takes an answer over several lines on the phone.** The own-words box in a question card grows
  to eight lines and Return starts a new line. The questions plugin quotes each line of such an answer ("> ") in the
  message the agent gets, so a line starting with / or ! no longer makes the message impossible to type (it was
  refused and retried every minute). A blocked session's menu keeps one line.
- **The peer link's version pin settles for a day, as the node link's does (sc-10369).** A control plane rolled back
  soon after an upgrade that brought a newer peer-link version (a failed health check) still links to its peers, and
  their pins follow it down; after a day, a lower version, a lost protection or a plain hello is refused as before. The
  pin is kept in a new `peers.link_pin` column (migration 0119); a version recorded before it counts as long settled.
- **A session's page keeps its head and message box in view (sc-9814).** In the dashboard, the session's name and
  status stay at the top of the window as the conversation scrolls (under the bar on a phone), with Details at their
  right; Details opens as a panel over the conversation. The message box stays at the bottom of the window all the way
  to the newest message, and the page opens at the newest message even when pictures in it load late.
- **Session titles start with the work.** The dashboard drops a leading "The session" or "This session" from a
  session's one-line summary, and the summaries plugin no longer writes one: the line is the session's title in a list of
  sessions.
- **Same-owner sealing starts by itself (sc-10378).** Without `same_owner` in node.yaml, a node starts sealing summaries
  and session names only to machines with its own owner the first time the owners the sign-in service shows (its own and
  its anchored nodes') include two different people or teams, and stays on (`same-owner` in its state folder): a plane
  with one person, or without recorded owners, changes nothing, and the control plane can't turn it off. `same_owner:
  true` turns it on from the start, `same_owner: false` keeps it off (with a warning at start if it had started).
- **A person's machines show their transcripts only to her own machines and devices (sc-10323, security).** While
  same-owner sealing is on (set, or started by itself on a plane with several owners), a node a person owns now checks each transcript read and search the control plane
  passes it, as well as the control plane's own policy check. It answers only:
  - itself;
  - her other machines, as the sign-in service records their owners;
  - her, through the app or dashboard (an admin reads only the machines she owns);
  - a read through a share.

  A parent's notice that its child finished carries the child's last message only when the child's machine shows it
  to the parent's. A terminal on one of her sessions is held to the same readers (sc-10390), since its scrollback
  shows the conversation.

  Anyone else is refused, and the refusal is noted in the node's audit log. A wrong policy no longer shows one person's
  sessions to another. Transcripts still cross the control plane unsealed; sealing each page to its reader comes next.
  The control plane now tells the node who a person reading is (`reader` on `link/transcript_serve` and
  `link/transcript_search_serve`), and whether a read goes through a share (`shared`).
- **A person's own machines seal summaries to her own devices (sc-10321, the node's part).** A machine a person
  owns asks the sign-in service, with a signed request, for the devices she recorded there and seals each summary to
  them too; the answer's version is kept on disk so a removed phone is never brought back by an older answer, and a
  sign-in service without the request means no devices. Machines of a team, the organisation or nobody are unchanged.
  The sign-in service's page and the app's button come next (sc-10382).
- **A node refused at its hello is heard (sc-10344, from hosted audit's review).** A node the control plane refused
  (a key that no longer matches its pin) only looked offline, and `/healthz` still counted it as linked, so a deploy's
  health check passed. Now `linkedNodes` counts only nodes whose hello was welcomed, each refused node is a `/healthz`
  warning, and the refusal is published on `access` as `node.link_refused`, once per reason. A node whose token keeps
  opening links that don't prove its keys (five within a minute) is published as `node.token_misused` and degraded on
  `/healthz`: most likely a copy of its token in someone else's hands, and a join replaces the token. The link
  contract lists `sign-key-proof` (sc-10343's `link/challenge` and `signKeyProof`) as a capability.
- **Sealed summaries and session names can go only to machines with the same owner (sc-10322).** With
  `summaries: {same_owner: true}` in node.yaml, a node seals them to itself and to the anchored nodes whose owner, as an
  admin confirmed it at the sign-in service, is its own, and believes them only from those: a member's summaries never
  reach another member's machine or the admins' machines. An owner that can't be checked leaves that node out, and a
  handover counts within 15 minutes. Off by default: nodes confirmed before owners were recorded have none, so confirm those again
  first (`fleetlayer identity status` shows which).
- **A node takes a secret put from its owner's device (sc-10117).** A put can be signed by a person's device with its
  approver key instead of by a node, and sent from the device to the control plane's `POST /v1/secrets/put` (device
  tokens only, checked as the person's `put_secret`); the target checks it with the key the sign-in service pinned for
  that person (asked live, never from the plane), and takes it only from the node's confirmed owner or a person listed
  in `identity: {put_secrets_from: […]}`. Names a person put stay theirs. A node asking the sign-in service for its own
  owner now reads its own key's pin (the answer names the key), a pin confirmed before owners were recorded can be
  confirmed again to get one, and an owner it can't read is an error, never "nobody". Puts from anyone are tighter too: a put can't
  take over the variable another put secret sets, a removal that arrives before its put still keeps that put out, and
  `fleetlayer secrets forget` leaves a floor so nothing sealed before it is taken after.
- **The sign-in service records each node's owner, confirmed with an admin's passkey (sc-10322, sc-10117).**
  Confirming a node's key now shows its owner as the control plane names it (a person, shown by handle and recorded by
  ID, which no one else can take later; a team; the organisation; or nobody: the admins'), and records exactly that
  owner, never the admin who confirms (who may be setting up someone else's machine); confirming again after a
  handover (`fleetlayer identity enrol` once the owner changed) records the new one. Nodes of the same tenant ask for
  it with a signed `POST /workload/owner`, and a node takes an owner only from there, never from the control plane: an
  answer is used for at most the age its check allows, never an older owner than one seen, and refused rather than
  guessed when the sign-in service can't be asked. `fleetlayer identity status` shows the node's own. Machines
  confirmed before this have no recorded owner: other nodes treat theirs as unknown, never as nobody's, until an admin
  confirms them again.
- **`fleetlayer lease values` and `applied` work through the MCP tool server.** The leases plugin listed both tools
  but answered "no tool called values" when they were called, so an applier (Quietdeck's Gmail-filter runner) could
  never report what it accepts or whether a claim was applied. The server now serves every tool it lists.
- **Another person's leases: the policy check works (sc-10309 fix).** The leases plugin asked the control plane
  whether an agent may `read` a holder's session, a question the plane didn't answer ("isn't something a tenant
  owns"), so another person's lease details were always hidden and every list logged a warning per holder. The plane now
  answers a look-only `read` on a session (`_fleetlayer.dev/access/check` with `peek`); the plugin keeps each answer a
  minute and logs a failed check once every 10 minutes.

- **Agents whose work is done say so instead of idling.** The basics and `fleetlayer-practices` now tell a session that
  has finished its work to stop the pings (unsubscribe or hand its subscriptions over); a session another session
  started for that work also wraps up and closes, leaving new unrelated work to a fresh session, while every other
  session stays open, rather than answering every incoming notice with "nothing to do".
- **The phone apps read sealed summaries (sc-9683, the app's part).** Android, and the iPhone from iOS 26. In the plane root settings, an admin's phone
  can **Read sealed summaries here**: it makes its own sealing key, binds it with the admin key (face or fingerprint)
  and sends the binding to the plane, and the admins' machines seal each new summary to it too. The phone opens one
  only when it's sealed to it, for the session it's shown under, and signed by that node's key as the fleet lists it
  and the phone pinned the first time. The app also now shows the control plane's summary sentence, which it skipped
  before.
  before. The iPhone app follows.
- **Claude Code's AskUserQuestion can become `fleetlayer ask` (sc-10149).** With `ask: true` in the Claude Code
  plugin's config (off by default), a `PreToolUse` hook refuses AskUserQuestion wherever the node's questions plugin
  serves the session, handing the agent its own questions as the `fleetlayer ask --form` to run and telling it to
  carry on (or finish its turn: the answer wakes it), and saying when the person is away or asleep. Anywhere else the
  question goes ahead. `fleetlayer ask hook` is the hook's command. Set-up:
  [fleetlayer-questions](plugins/questions.md#claude-codes-askuserquestion).
- **A question an agent asks with `fleetlayer ask` reaches your phone (sc-10149).** The plane pushes the questions
  plugin's `person.asked` to the phones of the people who may read the asking session, under their `question`
  setting: "Has a question for you" and the session's name, never the words. One `--to` a person notifies only them;
  a changed question doesn't notify again, a session notifies at most once a minute, and a low-priority one doesn't
  notify. The plane takes `person.asked` only from the node's plugin named `questions`, about a session that node has,
  and names the session itself. `--to` takes a handle (`dana`, `@dana`) and refuses anything else.
- **`fleetlayer session restart`: restart a session so it picks up a change** (sc-10353). Its agent is closed and
  resumed by its session ID in the same tab and folder, once it's idle with nothing typed and no prompt, keeping its
  tier, project, shares, subscriptions, watches and parent (which hears nothing). A session restarted while working or
  with background tasks is told so, with the tasks that stopped. `--all`, `--harness`, `--project` or `--tab` roll
  through a machine's sessions one at a time (`--dry-run` first); `--on <node>` and `--fleet` roll through another
  node's or the whole fleet's, each restart decided as `close` there. A person restarts one from the dashboard
  (Restart in a session's Details) or the phone (Restart in its menu), through `POST /v1/sessions/restart`, decided as
  their `close`. [Usage](usage.md#restarting-sessions) lists which changes need a restart.
- **The basics ask with `fleetlayer ask`.** Fleetlayer's basics and the `fleetlayer-practices` skill now tell agents
  to ask the person with `fleetlayer ask`, which doesn't stop the session, and to keep the harness's own question tool
  for when they truly can't go on without the answer.
- **The basics hook, after review (sc-10341).** A basics hook you delete by hand stays deleted, across restarts and
  updates (the plugin keeps a mark that it wrote it; `basics: false` and on again reinstalls it); taking it out removes only
  that hook from an entry it shares with yours; the plugin no longer writes `settings.json` if something else changed
  it since it was read, and keeps your keys in their order. `skills: false` now also removes the skills the node
  installed before, so the hook prints nothing.
- **A node's token without its keys drives nothing (security, sc-10343, from hosted audit's review).** A link served
  every method as its node from the moment it opened, and took the node's place at once, whether or not its hello was
  welcomed: someone holding a copied node token could act as the node (list and drive its sessions, take its messages)
  and push the real node off, with the key pins checked at hello alone. A link is now the node's only once its hello is
  welcomed. Until then it's served nothing but its hello and pings, what it sends unasked is ignored, it isn't routed
  to and doesn't replace the node's live link. A refused hello, or none within 10 seconds, closes it, and a node has at
  most four links waiting for their hello (the oldest makes way for a new one). The hello now proves the node's keys: its age keys are public, so it also
  signs the link's challenge (`link/challenge`) and its keys with the node's sign key (`signKeyProof`). Once a node has
  proved its sign key, a hello without a proof is refused; a node from before proofs still links, so it can update,
  and a join or `node add` resets the rule (a node rolled back to an older build, or that lost its key).
  A refused link that was never the node's no longer writes the fleet view's `linkRefused` while the node is linked,
  and is marked `unproven` when it isn't.
- **On a plane with several people, a webhook endpoint is its node's owner's (security, sc-10308).** Any agent could
  read every endpoint's settings and parser (what a sender delivers and how it's turned into events). Now an endpoint
  belongs to whoever owns its owner node, and once a second person signs in, other people's agents don't read it; one
  no node owns is for admins' agents. The dashboard shows a person who isn't an admin only the endpoints they may
  read. `owners:` can name an endpoint's owner.
- **A new Claude setup token is kept when its account is out of usage.** The AI accounts hub checks each token with
  one small request; an account at its weekly or 5-hour limit answers with the limit, which means the token works, so
  the hub now saves it rather than saying it doesn't work. A token can be replaced without waiting for the limit to reset.
- **A secret put the control plane refuses no longer makes its target a reader of the node's sealed data (part of
  sc-10322).** `fleetlayer secrets put` checks the target's keys at the sign-in service before sealing, as before, but
  records them as anchored (which also makes the target a reader of this node's sealed summaries and session names)
  only once the target's receipt is back. A mismatch is still refused at once.
- **A node on the main channel says when its control plane holds it back, and its trial checks more (sc-10229).**
  Nodes take a main build only after their plane, so a plane that hasn't named its build for a day, or hasn't taken a
  build that's been out a day, now shows in the node's heartbeat (update the plane). A build on trial must run the full
  ten minutes and run every plugin that ran on the build before, besides linking; a plugin that was already down doesn't
  count, and one that ran and then crashed once still passes. A main build whose commit GitHub can't compare (not on main) is skipped, instead of
  ending the update check.
- **The phone app offers the app API's version on every request (sc-10181).** It sends `Fleetlayer-Contract:
  app-api=1`. A control plane that speaks no version in common answers 426, and the app shows its sentence at the top
  of Sessions, with Update (the App Store) when it's the app that's behind; it asks again after a wait, so the notice
  goes once either side is upgraded. It reads the control plane's capabilities from `GET /v1/contracts` once connected,
  so newer features can check before they're offered.
- **New Session never picks a shared machine for you (sc-10303).** When the control plane suggests no machine, the
  phone and the dashboard used to fall back to the first one with room, which could be a team's. Now they pick one of
  yours or one nobody owns, and otherwise ask you to choose. The dashboard also marks shared machines in its machine
  menu and, once you choose one, says who else can read and message sessions there, as the phone does.
- **A machine restored with new keys links again after a join, and a node refused at its hello isn't shown online
  (sc-10329).** A build box resumed by a script that made fresh keys joined with its join token, but the control plane
  still held its old sign key and refused every link, so only `node add` let it back. A join now drops the sign key's
  pin as `node add` does, and the refusal names both ways back. Meanwhile the fleet view showed the box online on its
  last version, since a link counted as online from the moment it opened, before its hello was checked, and a refused
  node kept reconnecting: an auto-deployer read that as a build that couldn't link and rolled back two good builds.
  A node is now online only once its hello is welcomed, and one whose latest hello was refused carries
  `linkRefused: {reason, at}` in the fleet view. A join also closes the node's open links at once, and a hello only
  pins keys on a link whose token is still the node's. A hello refused for the node's keys says so
  (`data.reason: "key"`), and a node whose new build is on trial while its keys are refused no longer rolls the build
  back: the trial waits until it's let in, then starts again (unless the new build presents other keys than the one
  before, which the trial records: then the build broke them, and it goes back). The machines plugin also takes the node's sign key off a
  box before its snapshot and puts it back at the resume, as it does its other keys.
- **The phone's New Session says which machines are shared (sc-10260).** A team's machine shows as "shared" in the
  machine menu, and once chosen the form says which team can read and message sessions there ("everyone" for the
  organisation's own machines). Your own machines, and one nobody owns, say nothing.
- **Agents on a machine nobody owns keep their channels when a second person joins (sc-10305).** sc-10255 gave a
  channel nobody owns (a repository's CI, an alerts room) to admins' agents once a plane has more than one person, and
  left out agents on machines nobody owns, so their subscriptions stopped without a word the moment someone else
  signed in. Only an admin enrols a machine without an owner, so its agents now count as the admins' for channels,
  as they already did for what's on such machines. A member's agents still need `owners:` or a rule.
- **A subscription that stops being allowed says so (sc-10305).** When the rules change under an agent's own
  subscription (a second person joins, `owners:` gives the channel to someone else, a rule goes), the first event it
  misses is followed by one `access.subscription_stopped` event, delivered to the agent and shown to its owner, and to
  the admins when the agent's machine is nobody's; `access.subscription_resumed` says when it applies again. Each
  change is said once, after the event that revealed it went out. Watches aren't covered: they end when they fire.
- **Another person's leases show in the queue, not what they claim (sc-10309).** On a plane with more than one person,
  `fleetlayer lease list` and `lease show` gave every agent every lease's payload and reason, such as the other
  person's mail filter queries. Now they go only to:
  - the holder and its machine;
  - the kind's applier;
  - agents the access policy lets read the holder's session.

  Anyone else sees who holds and waits, marked `hidden`. Busy refusals, waiting lines and a stuck queue's status give
  reasons only for holders on the asker's machine. A plane with one person is unchanged.
- **Lease events and the Leases page's reading leave out what a lease claims and why (sc-10318).** `lease.started`,
  `lease.ended` and `lease.expired` carry the lease's ID, kind, holder and times, no payload, `payloadKey` or reason,
  and their summaries no reason. The `lease.kind` reading drops payload, reason and how a lease ended (`detail`). The
  dashboard's Leases page shows those only from what the leases plugin answers the person viewing it (sc-10266), and a
  service that applies leases reads them with `lease list --json` or `lease show`, as the kind's applier.
- **A member's machine gets no workload token by default (security, sc-10307).** On a plane with several people, the
  sign-in service gave a workload token for any audience, OpenBao's included, to any enrolled node, a member's too:
  `service:workload/<audience>` belongs to nobody, and nobody's things off a machine stayed everyone's. Now the
  default gives one only to the tenant's machines, the admins' and machines nobody owns; a member's or a team's
  machine (a rented one too) needs a rule naming the audience. The OpenBao guide says to bind
  each role on the node, never the audience or tenant alone. A plane of one person is unchanged.
- **An answer to an agent's question sent with no connection is kept on the phone (sc-10287).** The card says it's
  waiting to send, and the answer goes by itself once there's a connection, after a restart too. It names the
  question's version, so it never answers a question the agent has changed since. If it's refused once sent (someone
  answered first, the question changed or went), the card says why and can be answered again.
- **Every question waiting for you across the fleet, in one place on the phone (sc-10287).** While any session has a
  question for you, Sessions has a Questions row with how many. It opens them all, high priority first, then the
  oldest, each under its session's name (which opens the conversation), and each can be answered there. Pushed
  screens' round Back button now has a name for VoiceOver and TalkBack.
- **Sealed summaries are sealed to the plane's admin devices too (sc-9683, the node's part).** A node whose Unix user
  pinned the plane root (`fleetlayer plane root show --root fr_…`) checks the root's chain against the pin and how far
  it has checked it before, takes the sealing keys `GET /v1/seal-keys` serves only when one of the root's admins
  signed them (one per admin, never older than seen), and adds them to each summary's readers, on the admins' machines
  only (one person, or a machine an admin, the tenant or nobody owns: the fleet answer's `adminDevices`), so a
  member's sessions never reach the admins' devices. The pin check is shared with the command line
  (`root::check_pin`). The apps opening them comes next.

- **The dashboard suggests a new session's folders while names are sealed (sc-10079).** The control plane records no
  folders when names are sealed, so the New session page's suggestions went stale, then empty. It now suggests each
  machine's folders from its sessions the person may read (the fleet the dashboard's node opens), most recently
  active first, then the control plane's.
- **The phone answers questions an agent asks without stopping (sc-10287, first part).** A session's questions for
  the person (its `forms`, sc-10149) show as a card in its conversation, under what the agent last said: a topic, a
  title, each question with its options (the agent's recommended one marked) and a field for their own words. Nothing
  goes until Send, and the answer is sent with `POST /v1/sessions/form-answer`. If someone else answered first, the card
  says who and from which device; a question the agent changed or took back says so. A session with a question waiting
  has a "?" beside its name in the list. Questions addressed to someone else aren't shown.
- **Agents ask without stopping: `fleetlayer ask` (sc-10149).** A new plugin, `fleetlayer-questions`, on each node
  whose agents may ask. An agent asks (`fleetlayer ask "Ship it today?"`, `--option` for choices, `--many`, `--text`,
  up to four at once with `--form`) and carries on; the question shows on its session in every app, the first answer
  from any device is taken, and it comes back to the session as a message, once. `fleetlayer ask status` and `cancel`;
  `--replaces` changes a question. A `person.asked` event on the `questions` channel tells apps one is waiting (who
  asks and how many questions, never their words). Plugins can now name a message's delivery ID (`deliveryId` on
  `message/send`), so a retry after a restart isn't delivered twice. Set-up: [fleetlayer-questions](plugins/questions.md).
- **Pictures and files stay with a draft on the phone (sc-10161).** Before, a draft's words survived leaving the chat
  or closing the app, but the pictures and files attached to it were lost. They're now kept with the draft, for each
  session, until the message is sent or they're removed. They move with the draft when a session is followed or the
  draft is sent from an ended session's bar. If a session takes fewer than the draft holds, the box says so and Send
  waits until some are removed.
- **The chat's round Back and More buttons have names** for VoiceOver and TalkBack. They had icons only and were
  read as unnamed buttons.
- **A shared browser's tab groups show the session's tab while names are sealed (sc-10037).** A session using a shared
  tool is named to the control plane by its session ID, so its tab group showed that ID. Its node now seals the tab to
  the tool's node beside the request (`label` in `link/tool_open` and `link/tool_serve`, passed on unread); the tool's node names
  a new server's tab group after it when the caller's own node sealed it for that session, and the plane still sees
  only the ID. A tab used as a tool's argument (`{session}`) no longer starts with `-`.
- **A claim lease its service can't apply is refused, or ends saying why** (sc-10264). A `gmail-filter` lease for an
  account the filter service doesn't have was accepted, approved and sat held with no filter. A kind can now name its
  `applier:`, which says which values it takes (`fleetlayer lease values`), so an acquire naming another is refused
  at once with the ones it takes (`lease list` shows them), and reports each lease (`fleetlayer lease applied`, with
  `--failed` ending it as `not_applied` and telling its holder). The skill's and guides' examples no longer name an
  account.
- **A Leases page in the dashboard (sc-10266).** Every lease the leases plugin keeps, a tab per kind: the leases held,
  waiting and waiting for approval, who holds each (linked to its session), why, since when and when it runs out; a
  claim kind's payload as columns (a mail filter's account and query) and, for a kind whose claims a service applies,
  whether each one is in place; and the leases that ended in the last day, with how. The `lease.kind` reading carries
  each lease for it (`leases`, `ended`). Releasing or cancelling a lease from the page comes next.
- **Questions on a session, answered from any device (sc-10149, first part).** A plugin can put questions for a person
  on a session (`_fleetlayer.dev/session/forms`, grant `session.forms`); they show on the session's `meta.forms`, and a
  person answers with `POST /v1/sessions/form-answer`, checked as their `answer` on the session. The plane names who
  answered and the form's plugin takes the first answer to the version that's open. Only a signed-in person answers:
  nodes, agents and services are refused. The questions plugin and `fleetlayer ask`, built on this, come next
  ([Questions for a person](protocol.md#questions-for-a-person-forms-on-a-session)).
- **Select Text on the iPhone (sc-10159).** A long press on a message offers Copy (the whole message) and Select Text,
  which opens it in iOS's own text view: press and drag to select, handles, scrolling at the edge, iOS's Copy, Look Up
  and Translate. Android keeps selecting in place.
- **Every Claude Code session starts with Fleetlayer's basics.** The `fleetlayer` skill gains `basics.md`, a short
  index of how to work on a fleet (ask the person so they see it, then keep going; message by address; never poll;
  resume by session ID; leases before heavy builds; secrets never in chat; checks on everything in the background;
  git beside other sessions) and which skill to read for what. The Claude Code plugin adds a `SessionStart` hook to
  `~/.claude/settings.json` that prints it, so it's in context from the start and again after compaction; nobody's
  `CLAUDE.md` changes. `basics: false` in the plugin's config takes the hook out. Codex and other agents read the file
  from `~/.agents/skills/fleetlayer/basics.md` through the block in [Tell your agents about
  Fleetlayer](guides/agents-know-fleetlayer.md).
- **Two new skills.** `fleetlayer-practices` has those practices in full, and `fleetlayer-events` takes the
  channels, CI results, webhook endpoints and watches out of the `fleetlayer` skill, which is shorter for it.
- **Handing a machine over says what stays behind** (sc-10257). `invite add --node` and `node owner` move only the
  machine's owner: its earlier sessions' transcripts, sign-ins, secrets and files stay in its home, its token stays
  the same, and those sessions count as the new owner's. Both now say so when the machine had an owner or sessions,
  with the command to rotate its token. `invite add --role admin` warns when nobody has signed up yet, since whoever
  redeems the first admin invite owns every machine without an owner.

- **Pasting into the phone's message box works on iOS 27 (sc-10158).** The box on iOS is now iOS's own text view, so
  paste, the edit menu, dictation and selection behave as in any iPhone app. Android is unchanged.
- **The phone shows Send anyway and Retry only where the node has them.** A message held in a session's input box gets
  them when its node's link agreed `send-left` (`link.capabilities` in `GET /v1/fleet`); an older node's gets Send
  again and Delete.
- **A plane can't deliver one sealed message twice (sc-10148).** A node remembered at most 512 delivery IDs, for ten
  minutes by its own clock, while a sealed address stays usable for up to eleven, and the plane picks the IDs of its own
  deliveries: it could push a message's ID out with deliveries of its own, or wait out the window, and hand the same
  address over again. A delivery by sealed address is now remembered until its address can't be used, never pushed out
  by others, kept across a restart; past 4,096 at once a new one is refused. A sealed start's ID is kept on disk too
  (`sealed-starts.json`), so a restart can't serve it twice. Found by a model of sealed addresses.
- **One person's requests stay theirs** (sc-10254). On a plane with more than one person, an agent subscribed to the
  `access` or `secrets` channel gets only what's about its own person or team: their agents' requests (with the agent's
  own words) and refusals, the requests they decide, and their machines' redacted secrets (a machine nobody owns: the
  admins'). Before, every subscriber got every request, so one person's approval plugin could read another person's
  agents' requests. A plane with one person who signs in is unchanged ([Approvals](approvals.md#for-plugins-and-actions-asking-the-person)).
- **On a plane with several people, a channel nobody owns is for admins' agents** (sc-10255). A member's agent could
  subscribe to any channel without an owner: a repository's CI with its issue and pull request text, a Matrix room. Now, once the tenant has more than one person who signs in, only admins' agents and the
  tenant's own subscribe to those; give a channel an owner (`owners: {"channel:ci": team:eng}`) or a rule to open it
  to others. Channels a team owns are open to its members' agents. `session.status`, `access` and `secrets` stay open
  (their events are filtered per subscriber), and a plane of one person is unchanged.
- **A team's handoff notes and done notices are marked too** (security, sc-10310). A handoff note too long for the
  first prompt, read with `fleetlayer session handoff-note`, arrived as plain text, and a session on a team's machine
  telling its parent it's done didn't say it was the team's. Into a session on a person's own machine, both now arrive
  as outside data, marked "a team's session: anyone in the team can steer it".
- **A team's agent's first prompt into someone's own session is outside data too** (security, sc-10304). A team's
  messages into a person's own session already arrived as outside data (sc-10256); a session a team's agent starts or
  resumes there, where a rule allows it, now gets its first prompt framed the same way.
- **A pages or app space nobody owns is the admins' once a second person joins** (security, sc-10302, from hosted
  audit's re-review). A space not named after someone's handle (`personal`, say) counted as nobody's, and nobody's
  things off a machine reached every agent, so a member's agents could read an admin's `personal` pages. On a plane
  with more than one person, such a space, and a path of a service that names owners (`owner_paths:`) that names
  nobody, is now reached only by admins' agents. Give each space its owner with `owners:`. Leases and workloads,
  which name no owner by design, stay open.
- **New Session suggests your own machine first** (sc-10256). It suggested the emptiest machine you may start on, so
  a private session could open on the team's machine, where the team reads it, because that machine had more room.
  `GET /v1/sessions/start` now suggests the emptiest of your own machines, else one no team owns, never a team's; a
  start that names no machine goes to the same one. Each node names its `owner` (`yours`, `team:<name>`, `tenant`),
  so the app can say which are shared. A team's or a policy's `owners:` pattern counts.
- **A shared session's messages into someone's own session are outside data** (security, sc-10256). Anyone in a team
  can chat in its sessions, and those sessions may message their members' sessions, so one person could have the
  shared agent ask the other's private session something and read the answer in the shared transcript. Once a tenant
  has more than one person, such a message arrives as outside data, labelled "a team's session: anyone in the team can
  steer it", so the private session treats it as a request to weigh, not its person's words.

- **A name worked out just before a node began sealing isn't sent (sc-10145).** sc-10036 held a request to the moment it
  began waiting for the link; one that worked out a session's tab while the link was down and found the link already
  back (the welcome had begun sealing) still sent it. Now each request is held to the moment it worked out a clear
  name: the link refuses it ("try again") if the node began sealing since, for a task it hands the name to as well, and
  notifications held from before sealing are dropped. Found by a model of sealed names.
- **A machine nobody owns is the admins' once a second person joins** (security, sc-10253). A member's agents reached
  any node with no owner, and their requests about it went to her: on a home plane whose machines were never given
  owners, her agent could read the admin's sessions there and approve itself. Now, with more than one person, only the
  admins' agents (and agents nobody owns) reach a machine nobody owns, and requests about it go to the admins. A plane
  of one person is unchanged.

- **The push relay's `/healthz` reports real failures** (sc-10203). It used to answer "ok" whenever the process was
  up. It now answers JSON with each platform's sends over the last hour (`sent`, `gone`, `failedPhone`,
  `failedProvider`, `refused`, `lastError`). It answers 503 when Apple or Google refuses the relay's own key or
  account and nothing has got through since, or when more than half of a platform's recent sends failed for reasons
  that aren't one phone's. Error messages no longer carry the request URL, which held a phone's push token. New page:
  [The push relay](push-relay.md).
- **Icon pictures come from the plane, never from an agent's address** (sc-10224). A session icon's `--picture` or
  `--site` is fetched by the control plane as the rule is set (https only, a host name that resolves to public
  addresses, checked on every redirect, 1 MiB at most), re-encoded as a PNG of 256 pixels at most, and served from
  `GET /v1/icons/<hash>` to people whose fleet shows it. An agent that sets a picture learns nothing about who views
  it; the source address stays in the audit log and `fleetlayer icon list` for the agent that set it. Apps load a
  `picture` from the plane with their own token. A picture or site rule set before this shows no icon until it's set
  again.
- **Taking over a session's browser tab finds that session's browser by its ID** (sc-10111). A node now says which
  session opens a tool (`callerSessionId` on `link/tool_open`), and a view finds the session's browser by it, and is
  decided again on it every 30 seconds. Before, a session renamed while its browser stayed open could have its
  browser shown to someone who asked for another session that took its old tab name. A tab two sessions share is
  refused (ask for one by its session ID), so a view is never approved for one and given the other's browser.

- **A passkey made during a hold is never the agent's** (sc-10206). When a person takes over a browser from their
  phone, the bridge removes every virtual authenticator the agent added beforehand (`WebAuthn.disable` in every tab and every other site's frame in it)
  before anything is shown, and ends the hold if the browser won't; the agent can't add one back until the hold ends.
- **A fallback for some of a channel's subjects** (sc-10217). `fleetlayer-control fallback ci visualci@agents --subject
  'your-org/*'` sends the events nobody subscribes to on those subjects (a subject, a whole repository, or a prefix)
  to the session that owns them, ahead of the channel's own fallback and the fleet's trouble fallback, so one
  project's failed CI no longer lands with another project's coordinator. The closest pattern wins, and the delivery
  says it came as that fallback. Migration 0114 ([Events](events.md#events-nobody-hears),
  [CI results](guides/ci-results.md)).
- **A link opens the phone app on a fleet (sc-10202).** `ai.fleetlayer.mobile:/connect?fleet=<address>` fills the
  fleet's address in on the first screen (or "Add a fleet"), and shows a fleet the phone is already signed in to.
  Only https addresses; it never signs in by itself.
- **The push relay's image honours `FLEETLAYER_PUSH_CONFIG`.** Its image passed `--config /etc/fleetlayer-push/push.yaml`
  itself, which overrode the variable, so a deployment that set it crash-looped looking for the default path. The
  path now comes from the variable, else that default.
- **The person's password manager stays out of agents' tabs on pages that focus a field as they load.** A page that
  adds a field and focuses it in the same moment (Apple's new-key page, sign-up and token pages) had 1Password's menu
  open before Fleetlayer marked the field, and Chrome took the tab from the agent. Fields are now marked as they take
  focus, inside open shadow roots too, and an agent's `browser_navigate` ends a sign-in it showed the person, so the
  next page isn't left open to the password manager (sc-10201).
- **A request you see but don't decide says "Someone else decides", not "An admin decides".** Since requests go to
  whoever owns what they're about, an admin sees others' browser takeovers without deciding them, and a member's
  agents' requests may go to an admin or to a team: the dashboard and the phone no longer name an admin (sc-10143).
- **People are refused in plain words.** The phone app and the dashboard showed a person the policy's wording
  (`person:masha may not attach fitness@app-builds (access control: …)`). A person now reads "You can't chat in fitness
  on app-builds. If you need it, ask one of this place's admins"; agents still get the policy's words, and the rule is
  in the audit log.

- **An invite can hand machines over.** `fleetlayer-control invite add --node <machine>` (repeatable; `nodes` in the
  admin API's `invite`) names machines that become the person's when they join, recorded as the inviter's change. Before,
  `node owner` had to wait until they'd signed up.

- **A member's approval requests go to her, not to every admin (sc-10116).** A request goes to whoever owns what it's
  about: the person or team that owns its target, the tenant's admins for the tenant's own things, and the asking
  agent's owner for nobody's. Only whoever it goes to sees it, decides it and gets the push; an admin also sees their own agents'.
  An `ask:` rule can send its requests to `admins`, a team or a person with `approvers:`. The admin token and the
  operator's command line still decide anything, recorded as such. An admin's `access` feed leaves out refusals about
  another person's agents. The request's `goesTo` says who it went to. Upgrading: requests filed before this go to the
  admins, as they did. [Who decides a request](access-control.md#who-decides-a-request).
- **A team's members chat in the sessions on its machine by default.** They could only read them until a rule added
  `attach`, so a shared project's session stayed read-only for the people it was for. People's default (`own`) now
  lets them read, chat in (`attach`) and start (`start`) sessions on machines their teams own. Answering its prompts,
  interrupting or closing one still takes a rule, and a `deny` rule takes the rest away.

- **After accepting an invite, people are told what to do next.** The sign-in service's signed-in page, where someone
  lands after making their passkey, now says to install the Fleetlayer app, type the fleet's address (the new `fleet:`
  setting, the control plane's public address) and sign in with that passkey, when an app on a phone signs in there.
  And someone already signed in whom the policy doesn't let use the app sees "No access" before any passkey prompt,
  not after it. An **Open in the Fleetlayer app** button and a QR code (`ai.fleetlayer.mobile:/connect?fleet=…`) open
  the app on that fleet (app 0.2.1 or later). The invite page no longer says "Join Default" for a place nobody has named, nor the handle the admins
  chose for them.

- **Everyone signs in to the phone app by default.** A member invited to a fleet used to need a `sign_in` rule on
  `service:mobile`, and without one the app's sign-in ended on "No access" right after their passkey (admins got in,
  so whoever set it up never saw it). The built-in default now lets every person sign in to the app: its device acts
  as them only, so it opens nothing they couldn't reach already. A `deny` rule, or `default_people: deny`, takes it
  away.

- **A long lease queue that keeps moving isn't reported as stuck.** A kind's `stuck_after` now counts from when the
  first in line joined or from the last time a slot changed hands, whichever is later, so a merge queue eight deep
  that hands over every few minutes no longer turns its node's health check red; a slot that stops changing hands
  still does.
- **A held browser keeps more of the person's sign-in to themselves** (sc-10114). While a person holds a browser from
  their phone, the agent may switch on only the domains a page needs, no longer WebAuthn (which could route a passkey
  they create to the agent's virtual authenticator), FedCm, DeviceAccess, Autofill or Debugger, and what WebAuthn or
  Autofill report from the held tab never reaches it. A
  message from the agent's browser driver the bridge can't parse (a lone surrogate, nesting too deep) is refused,
  where it used to go on unchecked past the bridge's and the guard's refusals. An HTTP sign-in's
  `Fetch.authRequired` reaches the agent bare; a page that floods a hold with requests can't push the sign-in POST out
  of what the bridge remembers (past 4,096, no posted data is the agent's at all); a method name written with JSON
  escapes is read like any other, in the bridge and the browser guard. The phone hears when its input is dropped for
  coming too fast, the node gives up on a bridge that stops reading after five seconds, and Chrome starts without the
  node's `FLEETLAYER_*` variables (the bridge's focus key among them).
- **Versions for every protocol** (sc-10181). Each protocol and format that crosses a process or a machine (the node
  link, plugins, connected fleets, the HTTP API, events, the CLI's JSON and the rest) is now a contract with a name,
  a version and a list of capabilities. They're listed in one registry file. `fleetlayer contracts` prints the
  contracts your build speaks, and so does `GET /v1/contracts` on a control plane, which asks no sign-in. The
  handshakes don't use it yet: the node link, plugins and connected fleets move to it one by one. A new page says
  how two builds of different ages agree on a version, and which changes each stage allows
  ([Versions and compatibility](compatibility.md)).
- **Follow main, signed** (sc-10184). Every commit on main that passes CI is published as a signed prerelease,
  `main-<sha12>`, shaped like a release: Linux and macOS tarballs, a `build.json` (commit, version, height, the control
  plane's newest migration) covered by `SHA256SUMS`, signed by `main-build.yml` on main, and the five ghcr images by
  digest (`IMAGES`), with `:main` moving to the newest. Nodes follow it with `update: {channel: main}`, always checking
  the signature: the highest build at least `min_age_minutes` (30) old, never past their control plane's commit (the
  plane now names its version and commit when a node links), checked against the signed `build.json` so a node never
  moves to a lower height. Builds older than 14 days are pruned, keeping the newest 50; `scripts/release/verify
  main-<sha12>` checks one. Any build a node updates itself to now runs on trial: not linked to its control plane within
  ten minutes, or crashing three times at start, and the node goes back to the build before it and holds that one (a
  day, then for good after a second failure); a node updates only while linked and with no build on trial
  ([Following main](releasing.md#following-main)). The installer takes a main build too
  (`FLEETLAYER_VERSION=main-<sha12>`), checking its signature with cosign. Signatures are minted only by the job that signs, never one that runs
  build code; nodes, the installer and `scripts/release/verify` pin the signing run's repository, trigger and ref as
  well as the workflow, and a node skips a main build whose height isn't GitHub's count of commits to it. The installer won't
  install a main build without cosign, and a machine that runs a control plane never rolls back across a change in the
  control plane's migrations (the failed build stays, held, and the heartbeat says so).
- **The node link agrees on its version** (sc-10181, step 2). A node's hello now offers the versions of the link it
  speaks, and the control plane answers with the one they'll use, or refuses with a message that says whether the node
  or the control plane needs upgrading. Nodes and control planes from before this still link (they're taken as link 1),
  and a capacity limit from a newer node that the control plane doesn't know is ignored instead of refusing the node.
  `GET /v1/fleet` lists what each linked node's link agreed (`link`), so the apps can show Send anyway and Retry only
  for nodes that have them (`send-left`).
- **Plugins agree on their version with the node** (sc-10181, step 3). The node offers the plugin protocol versions it
  speaks, each plugin answers with the one it speaks, and a plugin the node shares none with is reported broken with a
  message saying whether to upgrade the node or the plugin. The node now also checks the plugin's ACP version. Plugins
  from before this still start: they're taken as speaking the version they name in `protocol`.
- **Connected fleets agree on the version of their link** (sc-10181, step 4). Before dialling, a plane reads the other
  plane's `/v1/contracts`; when both speak versioned contracts, the link's handshake carries the versions and binds
  them into its proofs, and a plane with no version in common is told which side to upgrade. Once two planes have
  agreed one, neither accepts the older handshake from the other again. Planes from before this still link as they did.
- **The app API says its version on every answer** (sc-10181, step 5). A request to the control plane's `/v1/` API may
  name the versions of `app-api` it speaks in a `Fleetlayer-Contract` header (`app-api=1-2`); every answer carries
  the version used, and an app with none in common gets `426 Upgrade Required` saying which side to upgrade. A request
  without the header counts as version 1, so today's apps carry on. The push relay now ignores fields it doesn't know
  in a phone's registration, so a newer app can add one; a push itself stays strict, so nothing readable rides
  beside its sealed payload.
- **Contract breaks are reported in CI** (sc-10181, step 6). The node link's hello and welcome and the plugin
  contract's metadata now have JSON Schemas, snapshotted in `crates/fleetlayer-protocol/schemas/`. A test lists what
  changed since the snapshot, as breaks and additions, on each CI run's summary page; during alpha it only reports.
  `scripts/check-contracts` prints the same, and `scripts/check-contracts snapshot <tag>` takes new snapshots at a
  release.
- **This build is tried against the last release** (sc-10181, step 7). A new Compat workflow links this build's
  control plane with the last release's node and the other way round, on each push to main, and says on its summary
  page whether each pair linked or was refused cleanly. Information only during alpha.
- **A node refuses state a newer node wrote** (sc-10181, step 8). `~/.local/state/fleetlayer/FORMAT` records the
  format of the node's state; a node rolled back past a change to it stops at start and says to run the newer build,
  instead of misreading the files. A key in node.yaml that the node doesn't know now says which build the node is, and
  to upgrade it if the key is from a newer Fleetlayer.
- **A delivery kind or turn cause from a newer Fleetlayer reads as unknown** (sc-10181), instead of making the whole
  message unreadable: a newer node or plugin can add one without an older one refusing what it sends.
- **Links never agree less than before** (sc-10342, from hosted audit's downgrade review). A node remembers the link
  version and protections it agreed with each control plane (`~/.local/state/fleetlayer/link-pins.json`) and refuses a
  plane that later agrees less, with a warning; a control plane does the same for each connected fleet, by version.
  Protections are the capabilities marked `pinned` in `contracts.toml` (`sealed-names`); a plane rolled back to a build
  without an ordinary feature still links. Rollbacks on either side still link too: a pinned version or protection
  is enforced only once it has held for a day, and a node is held only to what its own build speaks. A refusal is a
  problem on the node's heartbeat, and between planes a `peer.downgrade` event on `access`. The Compat workflow checks
  that each pair agreed exactly the version and capabilities both builds speak, and the release's build attestation.
- **A message of several paragraphs from the phone is sent again, instead of stopping half-typed in the input box.**
  Claude Code, when busy, shows a long typed line as a pasted block (`[Pasted text #4]`), and Fleetlayer waited for
  the line itself before pasting the rest, so a message with a long first paragraph stopped with only that paragraph
  in the box and "the line then read something else". A long first line now counts as ours in either form. One
  session's stuck input box (an earlier message left there, someone typing) also no longer marks its node unhealthy;
  the node's health shows only delivery failures (the session manager unreachable, keys or pastes failing).
- **A message held in a session's input box never blocks you** (sc-10153). Held messages get Send anyway (Enter on
  what the box holds, `POST /v1/sessions/send-anyway`) and Retry (Enter when it's all still there, or typed again in
  full when only part went in, however long ago). Your next message sends a held one first when the box still holds
  exactly it, so they arrive in order. A held message resolves by itself once its box empties, as sent or gone, through
  each session's new `leftSays` and `resolvedSays`. The phone app shows a held message with Send anyway, Retry and
  Delete, and drops it or offers it again as the session's box resolves it.
- **Internals: sealed names are model-checked** (sc-10144). Three models check that a plane that seals never receives a
  clear name, that a node shows only names the session's node sealed (never an older one after a newer), and that a
  sealed message reaches only the session it names, once. They found two gaps, both open and filed: a request that
  works out its name while the link is down and finds the link back, sealed, can still go under its tab (sc-10145);
  and a plane can deliver a sealed message twice by pushing its delivery ID out of the node's memory, or once the ID
  runs out while the address, by a clock up to a minute ahead, is still fresh (sc-10148)
  ([Internals](internals.md#sealed-names-the-control-plane-never-reads-a-sessions-name)).
- **Agents set people's notifications and sessions' icons** (sc-10142). Each person's notification settings (which
  events notify them: `needs-you`, `question`, `done`, `message`; on which devices: phone, web, desktop, Slack, email;
  per session, and mutes) are on the control plane now, for the phone, the web chat and the desktop to follow
  (`GET`/`PUT /v1/me/notify`, and `notify` on each session of a device's fleet). An agent sets them with `fleetlayer
  notify`: its node owner's, and someone else's only for a session it started (or one on its own node shared with them)
  while they allow agents; every change is audited, and a permission prompt the person may answer still reaches them when an agent
  muted it. Phone pushes follow the settings. Sessions get icons by rule, each for one node's sessions (`fleetlayer icon set --project|--folder|--session`,
  a library icon, text, a site's icon or a logo), shown as `icon` on each session in `/v1/fleet`.
  [Notifications](notifications.md)
- **Internals: browser keys are model-checked** (sc-10103). A new section shows a tab's sign-in as a state machine and
  checks that a challenge signs in once, that no page is shown on a "yes" older than a "no" the dashboard heard, and
  that the idle sweep spares a key used since it read it. The model found two races, both now fixed: the sweep revoked
  a key used a moment after it read it as idle, and an old "yes" arriving after a newer "no" let a browser signing in
  just then see pages ([Internals](internals.md#browser-keys-a-key-that-cant-sign-in-shows-nothing-more)).
- **A request that waited out a link outage isn't sent in the clear to a plane that began sealing names (sc-10036).**
  A node that hadn't heard names were sealed worked out a session's name as its tab while its link was down, and a
  request that waited for the link sent it once the link came back, even to a plane restarted with `sealed_names`
  on meanwhile. Now the node refuses to send such a request ("try again"), and the second try names the session by
  its ID.
- **Sessions don't vanish while their node reconnects** (sc-10119). A restarted node's first lists hold only what its
  session managers have reported so far, and each list replaced the last, so `/v1/fleet` briefly left out sessions that
  were still running, and a phone's chat said "This session is gone" mid-typing. The sessions of a node that isn't
  linked (the control plane's own restart included) are now listed with `reconnecting: true` and `lastSeen` for
  `reconnect_minutes` (in `control.yaml`, 5 by default; after that they're listed unmarked under an offline node, as
  before), and those a node leaves out within a minute of linking stay listed the same way until it lists them again.
  [Dashboard](dashboard.md)
- **The phone's "it wasn't sent" notice goes once the session moves on.** A message whose text was left in a
  session's input line and then sent or cleared there stopped with the node's reason under it, and stayed there
  until deleted, long after the box was empty. It now leaves by itself once the session takes a turn after it
  stopped, or a later message to that session goes through. A message refused because the input line read something
  else after it was typed there was shown as failed, with only Delete: it's now held the same way, with Send again
  first.
- **The phone's chat never blanks while its session reconnects.** The app showed a conversation only while its
  session was in the plane's latest list, so a node restart or a deploy flashed "This session has ended" and took the
  message box with it. A chat now keeps the session as last heard and shows "Reconnecting…" at the top while it's
  missing (or the machine is offline, or the plane can't be reached), and says it has ended only when the session
  stops running or its node has been back 45 seconds without it. An ended chat keeps its draft, with Resume, Send to…
  (another running session) and Copy above the message box; a session that goes on as a new one in the same tab is
  followed, draft and all. Drafts are also saved the moment the app goes to the background.
  [Phone app](guides/phone-app.md#screens)
- **Taking over a browser tab is the person's own approval** (sc-10109, sc-10115). The request names them: they
  approve it with their own passkey, Touch ID or Face ID, and an admin may refuse it but no longer approves it for
  them (a member who isn't an admin couldn't approve their own before). The approval is bound to the device asking,
  which the request names, and to the session's browser connection, and waits five minutes to be used instead of an
  hour. Also: of several connections to the same browser the newest is taken over (two used to block takeovers); a node
  that's offline is refused before anything is asked; someone who may attach but not use the browser learns nothing
  about it; a removed device's views end at once; a view the control plane can't decide again ends; and the 30-second
  recheck of open streams restarts after a failure and is a `/healthz` problem when it stops.
- **Hand a secret to a session without it entering the chat** (`fleetlayer secrets put <name> --node <node>`, sc-10117).
  The value is read hidden from the terminal (or from stdin), sealed and signed on that machine to the target node's
  keys, and relayed by the control plane, which sees only the name and keeps nothing, and can't forge, replay or
  silently drop one (the target checks the putting node's signature and answers with a receipt). The target must be
  online. On the node it's `secret://<name>` for `fleetlayer secrets run` (which also sets the credential variable
  chosen with `--env`), optionally a file in `~/.local/share/fleetlayer/secret-files` (`--file`), scrubbed like any
  delivered secret and kept across restarts; `--session` tells a session its name, never its value.
  `fleetlayer secrets remove` takes it away. A new policy verb, `put_secret` on `secret:<name>@<node>`: agents on their
  owner's nodes, asked the first time like `sync`, never sessions listed in `untrusted:`. A node from before this
  release refuses puts, saying to upgrade it.
- **Inviting someone is easier to get right** (found by a dry run of adding a family member to a fleet).
  `fleetlayer-control invite add` now prints the link to send, not only the code, when `control.yaml` sets `signin:`.
  The code stays alone on stdout for scripts. When a person, not an agent, is refused (in the phone app or on the
  dashboard), the refusal now says to ask one of the place's admins instead of "report it to your person". The
  sign-in docs register the phone app under the name it really signs in with (`mobile`, returning to
  `ai.fleetlayer.mobile:/signin`), and say that members need a `sign_in` rule on `service:mobile`. The household
  guide gives every step of inviting someone, in the order they work.

- **A late "yes" about a browser key no longer undoes a "no".** The dashboard's answer cache took whichever answer
  arrived last, so an older check's "yes" landing after a newer "no" let a browser that was signing in just then see
  pages for up to a minute after its key stopped working. Answers are now numbered by when they were asked, and an
  older one never replaces a newer one, even after the newer one stops being trusted. Found by the browser-keys model.
- **The idle sweep no longer revokes a browser key used while it ran.** It picked keys unused for 90 days, then revoked
  each, so a key that signed a browser in between was revoked anyway. The revoke now checks the key is still unused, in
  the same statement. Found by the browser-keys model.
- **A dashboard with a `view` token is ready again.** Its `/healthz` read the fleet with no person, which the control
  plane refuses a view token, so it always answered 503 and Kubernetes never marked it ready (a `browser_keys`
  dashboard, sc-9994). For a view token it now answers 200 while the control plane answers and takes the token.
- **The internals page shows how each checked part works** (sc-10067). Each section now opens with a plain account
  and a state machine drawn from every state its model reaches (a lock holder, a federation ID's record, a delivery ID,
  a held message, a switch), above the rules and what the checker found; a generated map at the top says which part
  each section covers, and the page says once what "checked every way it can go" covers and what it doesn't.
- **A message to a connected fleet is never delivered twice after a timeout on the receiving side, and arrives within
  what its sender waits** (sc-9944). The peer message model gained a receiving plane whose own delivery to the session
  times out: it answered "not delivered" and forgot the federation ID, though the session may have taken it, so a
  resend was told "not delivered" or, once the node's own record was gone, delivered again. Now such a delivery (or a held one) is kept and answered "pending", then and to every
  resend. The sending plane tells the other its wait (`deadlineMs`, at most ten seconds, less the way back) and waits
  no longer than its own sender does, and the receiving plane delivers within it. "It may still arrive" answers carry
  `mayHaveArrived`. The node writes its delivery IDs on the blocking pool, still in order and before each handover.
  Docs: internals (a generated diagram), connected fleets.

- **Fixed: the control plane's storage key from the plane signer failed about half the time** (sc-9507). The signer
  read the control plane's one-time X25519 key as an Ed25519 key, which most X25519 keys aren't, so push handles often
  stayed unsealed until a lucky retry. It also wrote the secret before a waiting signer had a folder; it now refuses
  until the plane is set up. Found by the cells end-to-end run.
- **Link your own Google account** (sc-10092). Someone who signs in with a passkey can now link their account at a
  configured provider (Google Workspace, any OpenID Connect provider) under Linked accounts on the sign-in service's
  signed-in page, then use "Continue with Google" without an admin's invite. Linking and unlinking each take a fresh
  passkey (not one held for the operator's approval), and linking must come back to the same browser session. A link
  is refused for an account linked to anyone already (without naming them), for a second account at the same
  provider, or for someone who isn't a member of the provider's tenant. Unlinking never leaves the person without a
  way in, and signs out the browsers that came through that provider. Both send the person a security email and go in
  the audit log (`upstream_linked`, the new `upstream_unlinked`). [Sign-in](plugins/signin.md#linked-accounts)
- **`/healthz` names linked nodes too old for the control plane.** It knows the oldest node version it fully supports
  (now 0.4.28, raised with each "Upgrading" note that needs it) and lists linked nodes below it under `degraded`, by
  name and version, so an uptime check goes red when the control plane runs ahead of its nodes into a combination where
  features break (a control plane ran 11 hours that way, every check green). Nodes merely older than the control plane
  are `warnings`. The node list says why (`versionProblem`), and the dashboard shows "too old" beside the version
  (sc-10084).
- **A node can seal its session names itself (sc-10086).** `names: {sealed: true}` in node.yaml seals that node's
  session names from its start on, whatever the control plane says, so a plane someone else runs can't keep them
  readable: the same one-way switch as the control plane's `sealed_names`, set before the node links. The node tells
  the plane when it links; the plane records it for good and refuses a policy rule that names some of that node's
  sessions and not others. Other nodes seal addresses to it only when they seal too: set it on every node to keep a
  whole fleet's names from the plane. With names sealed either way, transcript search hits come back named by
  session ID, no longer by tab. Docs: envelopes (sealed session names), the skill.
- **Nothing a sender names gets a message past a usage hold.** A node let a delivery past the hold for a session paused
  for usage when its subkind started with `usage.`, which senders choose: another node's session, a service token, or
  an event's kind, so the usage channel's own events also reached a paused session subscribed to them. Now only the
  control plane's own notices pass, marked as such on the delivery (`usageNotice`), and a message or service send
  naming a `usage.` subkind is refused. The usage holds model checks it ([Internals](internals.md#messages-held-for-a-paused-session-none-lost-none-twice-in-order)).
- **A session ID that reads like a reserved name no longer becomes a session's name** (sc-10071). A session whose tab
  reads like a person, team, role or plugin already acted under its session ID. Now, when that ID itself reads like one
  (`plugin:x`, from a harness that lets a session choose its ID), the node names it `session-plugin-x`. So it can't
  subscribe or open tools as `plugin:x@node`. Today's harnesses give UUIDs, so nothing changes for them.
- **A hosted cell's dashboard signs people in with browser keys** (sc-9507, sc-9994). The provisioner gives each cell's
  dashboard its own Secret with a `view` token and, when `provisioner.public.dashboard_url` is set, its public address;
  the control plane takes the token's hash and the address from `cell-secrets` at start (new settings
  `view_token_at_start` and `dashboard_file`), and the dashboard reads its address from a file (`base_url_file`). The
  plane's owner pairs each browser from the Fleetlayer app. The admission policy lets a dashboard pod mount only that
  Secret. [Cells](cells.md), [browser keys](browser-keys.md#the-dashboards-side)
- **Hosted cells run with session names sealed** too (`sealed_names: true` in the cell's control.yaml, beside
  `sealed_summaries`), now that sealed names cover every place a plane named a session (sc-9581, sc-9507).

- **Sign in to a view-only dashboard with a paired browser** (sc-9994). `browser_keys: true` in a view-only
  dashboard's settings adds `/_/browser`: the browser makes a key it can't export and shows it as a QR code to scan in
  the Fleetlayer app (Settings, Plane root, Browsers, Pair a browser), with a Copy code button and its fingerprint.
  Once paired, the page signs in by itself as the person the owner chose. Each page rechecks the key with the control
  plane at least every minute, so unpairing a browser or removing its person signs it out within a minute.
  `fleetlayer-dashboard demo --browser-keys` shows it with a made-up fleet. [Browser keys](browser-keys.md#the-dashboards-side).
- **A node can seal its summaries itself** (sc-9686). `summaries: {sealed: true}` in node.yaml seals every summary the
  node publishes from its start on, whatever the control plane says, so a plane someone else runs can't keep them
  readable. It's the same one-way switch the control plane's `sealed_summaries` flips. A node that seals summaries, either way,
  now refuses catch-ups ("since your last message"), whose text the control plane would read.
- **Browser keys, second part: signing in with them** (sc-9994). A view-only dashboard, with its `view` token only,
  asks the control plane for a single-use challenge for a browser's key, the browser signs it, and the control plane
  answers who it is. It also answers the dashboard's rechecks, at least every minute. Only an active key whose person is
  still a member, used in the last 90 days and paired on the plane's current dashboard, signs anyone in. [Browser keys](browser-keys.md#signing-in).

- **A switch never leaves two sessions in a tab or none, and the new one can always read its note** (sc-9944). A
  stateright model of `session switch` (fleetlayer-models handoff_switch) found three ways, each a counterexample with
  its fix off. The control plane deleted the handoff when the start didn't answer in time, though the session could
  start after that and then not read its note. The switch resumed the old session on any error, a timeout included,
  next to a new one that had started. A node restart after the close forgot the switch and left the tab empty. Now a
  handoff is taken back only when its start certainly failed (a session waiting at its startup screen may have
  started, so its handoff is kept). An unsure switch waits until no start of the tab can still come, then looks in the tab. Switches are kept
  in `switches.json` and settled after a restart, once the session manager has listed its sessions, and only one switch
  per session runs at a time; one that can't settle tries again every five minutes and shows as a node problem. A handoff that timed out says the new session may have started. Docs: internals (three generated diagrams), usage, the skill, guides-to-write.

- **Browser keys, first part: adding and revoking them** (sc-9994). The plane's owner adds a browser's own key from the
  Fleetlayer app with a statement their plane-root admin key signs, for viewing as one person (made on first use).
  The control plane takes it only from a current root admin, for its own plane, root and dashboard, signed within five
  minutes, and only once per key. It revokes keys on request, when their person is signed out everywhere, and after 90
  days unused. The dashboard's sign-in with them comes next. [Browser keys](browser-keys.md).
- **Pair a browser with your plane from the phone app** (sc-9994). On an admin phone, Settings, then Plane root, then
  Browsers lists the browsers that open the plane's view-only dashboard, unpairs them, and pairs a new one: scan the QR
  code its pairing page shows (or paste its code), compare the browser's name, address and key fingerprint, choose the
  person it signs in as, and sign with your face or fingerprint. The app refuses a code for another plane or from any
  address but the dashboard the plane publishes. Android scans with CameraX and ZXing; the camera permission is asked
  for the first time it's used ([Plane root](plane-root.md#in-the-fleetlayer-app), [Browser keys](browser-keys.md)).
- **Taking over a session's browser tab from your phone, first part: the control plane** (sc-9817). A signed-in
  device asks `POST /v1/sessions/browser/view` for a session's open browser. It's decided as your own use of that
  browser and your attach on the session, never through a share, and always asked, for that one view. The control
  plane relays the view's stream (one a tab, two a person, 15 minutes at most) and ends it when the session's
  browser connection closes, the device signs out or access control no longer allows it
  ([protocol](protocol.md#taking-over-a-browser-tab)).
- **Taking over a session's browser tab: the whole browser is held, and the phone fills sign-in forms** (sc-9817,
  sc-10108, sc-10110). While a person holds a tab, every tab of the agent's browser takes only what keeps it alive
  (from another tab on the same site, the agent could otherwise read the held page), scripts in its other tabs are
  paused, and what the held page logs or requests never reaches the agent's records. The phone's taps no longer let
  the computer's password manager into the tab. The phone can reload the page (clearing what the agent left in it),
  and fill a sign-in form from its own username and password fields: the bridge types them in its own isolated world,
  only into the frame whose origin the phone showed, and what the person types is masked in what the agent's browser
  sends back. See [protocol](protocol.md#taking-over-a-browser-tab).
- **Taking over a session's browser tab, second part: the computer's side** (sc-9817). The node serving the browser
  seals the view with the phone end to end (it accepts only a phone the fleet's sign-in service pins for that
  person) and shows the agent's tab live: Chrome's screencast to the phone, and the phone's taps, scrolls, typing and
  a few keys into the tab, with the page's address first and on every navigation. A tap aimed at a picture that's no
  longer on the screen is dropped. While the person holds the tab, every call of the agent's in it is refused in words
  saying why (nothing but what keeps the tab alive), and the session is told when the person takes the tab and when
  they hand it back. The fleet's own pages are never shown. The phone apps' side comes next.
- **A `view` token scope** for view-only dashboards. It reads as the person the request names, and only as them, and
  the control plane refuses it every change, whoever it names. Until now a view-only dashboard's token was a delegate
  token, which could approve. A token scope this release doesn't know (a newer one's, after a rollback) now reads
  nothing, where it used to read like `read`. See [Access control](access-control.md).
- **The sync server checks who sent a request before reading it.** A sync client now sends the bytes it signed as
  they were signed. The server checks the signature over them, the route and time, and for an upload that the signer
  has an account, all before decoding anything. An upload at the size limit from someone without an account used to
  cost it the request's decoding (over 30 seconds of a thread when packed with compressed public keys) and about
  900 MiB of memory; now it costs one pass over the body and the body's own memory. Requests
  and answers are also read and written off the threads that answer the others, so `/health` keeps answering while a
  large one is handled, and public keys are read only in the full form Fleetlayer has always written. Clients and
  servers from before this change can't talk to each other.
- **The sync server can't be kept busy by an unsigned upload.** It reads a request before checking its signature, and a
  request packed with public keys in their compressed form, each costing 50 times a full key to read, could hold one of
  its threads for tens of seconds. Keys are now read only in the full form Fleetlayer has always written, and requests
  are read off the threads that answer the others, so `/health` keeps answering while a large upload is read.

- **Messages held for a paused session survive a restart, keep their order and are never lost unsaid** (sc-9944). A
  model of usage holds found three ways they could go wrong. A release now drains the held list on disk, taking each
  message off only once it's handed over, so a node that restarts mid-release resumes it and delivers none twice. A
  message sent while the release runs waits behind the held ones. A held message that can't be handed over is
  reported as `usage.dropped` (reason `failed`) instead of only logged. See
  [Internals](internals.md#messages-held-for-a-paused-session-none-lost-none-twice-in-order).
- **A message to a session arrives once, and its sender is told the truth.** A model of local delivery (sc-9944)
  found six ways a message could go in twice or its sender be misled. Now:
  - a session's resend of the same text keeps its delivery ID, for up to ten minutes, while the last answer said it
    may still arrive, and the target's node never hands an ID over twice, a restart included (the IDs are kept in
    `delivery-ids.json`). After "delivered", the same text is a new message: a second "yes" isn't swallowed;
  - a resend after a certain "not delivered" goes in, while one after "it may still arrive" doesn't;
  - each send carries how long its sender still waits, and every hop answers within it, so a send the sender gave up
    on can't arrive after its resend;
  - a timeout says the message may still arrive, where before it read as a failure;
  - a plugin's send gives up after 15 seconds, inside the plugin's own wait, and an event nobody waits on keeps the
    node's times;
  - a harness that went quiet after taking a message is "it may have arrived", never "refused", and the node doesn't
    type it in as well; a started session whose first prompt may not have gone in says so;
  - a started session's first prompt keeps one ID through its retries, and a message held for a paused session is
    held once however often it's resent;
  - Codex's channel doesn't start a turn after a steer that got no answer, and a message sent with `--queue` to a
    thread Codex is asking a question in waits in the thread's own queue, never typed into the question;
  - an event the node says may have arrived isn't retried.

  The counterexamples are drawn on [Internals](internals.md#a-message-to-a-session-it-arrives-once-and-the-sender-is-told-the-truth).

- **A smoke test for a control plane you've just deployed**: `scripts/smoke <api-url> [--hooks <url>] [--commit <sha>]`
  waits for `/healthz` to answer healthy, checks `/version` names the commit you deployed and the webhooks port answers,
  and fails with the reason. Each release's control image passes it before it's signed
  ([Run the control plane in a container](guides/control-plane-container.md#restarts-and-upgrades)).
- **base64 0.23 everywhere.** The sync engine and sync server move up from 0.13, and the tmux, rex and shared folders
  plugins from 0.22. What's stored and sent reads and writes the same (account keys, public keys, the documents' HMACs
  in file names and paths), checked against base64 0.13's output; an account key pasted without its trailing `=`
  still imports.
- **rand 0.10 and getrandom 0.4 everywhere.** The control plane, cells, push relay, sign-in, Claude Code plugin, sync
  engine and their tests move to the current rand and getrandom. The sync engine makes account keys itself (32 random
  bytes until they're a valid key, as libsecp256k1 does) instead of through rand 0.8, and its seeded test generator
  stays out of every normal build.
- **A view-only dashboard.** `view_only: true` in the dashboard's settings shows everything and changes nothing: the
  routes that would change something aren't served (they answer 404), their forms and the New session button aren't
  shown, and every page says the dashboard is view-only. For a hosted cell's dashboard, and anywhere people should
  watch without acting. `fleetlayer-dashboard demo --view-only` shows it.
- **Push handles are sealed at rest on a plane with a signer** (sc-9507). The plane signer keeps a random secret
  (`storage.key` in its state directory) and gives the control plane a key derived from it for push handles only
  (`link/plane_storage_key`, asked at each start). The control plane seals each phone's handle under it, bound to the
  device, and seals the handles stored before at once, so a copy of its database (a hosted cell's replica, a backup)
  holds none in clear. A signer that loses its state directory loses the key: the handles it sealed are forgotten and
  each phone turns push on again. Update the signer before or with the control plane: until it has the key, a control
  plane stores handles as they come and sends to them, but a handle already sealed waits for the key, so while a
  plane's signer is down after a restart, those phones get no pushes. A key that opens none of the sealed handles
  (a signer whose `storage.key` was lost) forgets none of them and shows in `/healthz`. An older control plane
  reads a sealed handle as a handle: rolling back without the database from before the upgrade turns push off on
  every phone until it's turned on again. Planes without a signer are unchanged.
- **Each hosted cell runs its own view-only dashboard,** in a pod of its own (the Deployment and Service `dashboard`,
  port 7690) when the release names a `dashboard` image; the node image now carries `fleetlayer-dashboard`. It reads
  the cell's control plane and nothing else, and says sign-in isn't set up yet until the plane's devices can sign in.
  A view-only dashboard may now run with no sign-in and no token for that, and `serve` takes its settings from
  `FLEETLAYER_DASHBOARD_CONFIG`.
- **The provisioner gives each cell's dashboard address and public addresses:** `dashboard_address`, and `hooks_url`
  and `dashboard_url` filled in from the new optional `provisioner.public` patterns (`{cell}` for the cell's name),
  null when unset, so an account service can show a cell's owner where to send webhooks and open the dashboard.
- **The provisioner gives each cell's hooks address** (`hooks_address` in `GET /v1/cells/<name>`, port 7601), for
  the ingress to route a cell's webhook hostname to it.
- **With sealed names, a privileged agent is still kept from other fleets** (sc-10057). The check of what an agent
  could read elsewhere found sessions by their tabs, which nodes no longer report while names are sealed, and so
  found none: it now finds them by session ID.
- **With sealed names, subscriptions start their session by ID** (sc-10056). A subscription for a session named by
  its ID finds it running by that ID and resumes it by ID, under the tab its node knows it by; one that can't be
  resumed starts fresh in a `sub-<id>` tab. A handoff's new session can read its note in the first minutes, before
  the plane knows its ID. `fleetlayer subscribe` and `events` with a `--target` on another node are refused on the
  node, before the name is sent (the plane refused them anyway).
- **With sealed names, session reports carry no names in the clear** (sc-9581). A node sends its sessions' tab, title,
  folder and workspace only in their sealed directory entries, and leaves out the open link and resume command, which
  can carry them. A node whose fleet seals names shows no name for a session whose entry doesn't open, never one the
  plane put in the clear. The plane and the phone show sessions by ID until the phone can open entries. Projects
  are sealed with the names; senders of a session's last turn are left out; a plane says it seals names in its
  welcome (`sealedNames`), so a node's first report already goes without them. Self-subscriptions, watches and the
  parent a node records name sessions by ID, handoffs and switches onto the same node seal their tab, and a handoff
  from another node's session names it in the new prompt only by its node. Subscription starts by tab, interviews,
  guest-share warnings and suggested folders don't work with names sealed yet.
- **A resume needs the right to act on the session** (sc-9581). Resuming makes the caller the session's parent, with
  close and read of its whole history, so it's now checked as `close` and `read` of the session as well as `start`.
  A session that may only start sessions on a node can't resume someone else's ended session there; its parent or a
  rule naming it still can. People and subscriptions resume as before. A runner or a shell on another node that
  resumes sessions it didn't start needs a rule granting it `close` and `read` of them, where `start` was enough.
- **`children` rules work with sealed names** (sc-9581). The control plane decides them by session ID, so a policy
  with a `children` rule no longer stops `sealed_names` from being turned on, nor a sealed start.
- **With sealed names, the sender is sealed too** (sc-9581). A session sends to another node as its session ID, with its
  tab and label sealed to the target node beside the address, and the receiving node shows the message as from them.
  Every other request a session makes of the control plane names it by its session ID as well, so with `sealed_names`
  on the plane decides and logs callers by `<session id>@<node>` and never reads their tabs.
- **`children` rules go by the requesting session's own ID** (sc-9581). When two sessions share a tab (after a
  resume or a handoff), only the one that started a session has `children` rights over it: nodes send the caller's
  session ID with session actions, transcript reads and terminals (`callerSessionId`), as with messages, starts and
  tier changes, and the control plane decides by it. Before, neither had them while their tab was shared.
- **A session's parent is kept by the session ID its node vouches for** (sc-9581), not found from its tab, so a
  session that takes the parent's tab right after never inherits its `children` rights, and nodes send the caller's
  ID with their own starts (`link/session_parent`'s `callerSessionId`). A running session with no tab the plane can
  read counts as running (subscriptions held by it stay its own through a handoff, and events reach it by ID), and a
  guest's interviewer is the session its start answered with, never one that took the guest's tab name first.
- **Subscriptions to a subject prefix, and Alertmanager subjects from several labels.** A subscription, watch or
  `fleetlayer events --subject` to `prefix/*` hears every subject that starts with `prefix/`, and an Alertmanager
  endpoint's `?subject_label=namespace,alertname` makes subjects such as `visualci/RendersFailing`, so an owner hears
  every alert of its namespace and can still pick one out (sc-10020).
- **A lease that runs into its TTL tells its holder, not the node's health.** The holder gets a message saying how
  long the lease was held and what to do next time, and a `lease.expired` event goes to the kind's `signals` channel
  (`capacity`). The authority's health turns red only for its own faults (settings, outbox, fleet reads, a stuck
  queue), so an agent outliving its lease no longer pages whoever runs the machine (sc-10016).
- **The sync server has an image of its own.** `ghcr.io/fleetlayer/fleetlayer-sync-server` comes with each release
  for x86-64 and ARM, built, scanned, signed and attested like the other images and listed in `IMAGES`;
  `fleetlayer-sync-server --version` names its version and commit (sc-9993).
- **A node image comes with each release.** `ghcr.io/fleetlayer/fleetlayer-node` (`fleetlayer-node`, the plane signer
  and the dashboard, no entrypoint) is what a hosted cell's `node:` and `dashboard:` name. Until now only Nathan's own
  builds had one, so a cell on a public release couldn't run its plane signer or dashboard. `IMAGES` lists five images.
- **The sync server comes with the releases.** `fleetlayer-sync-server` is in every release's tarballs and the
  installer, and a node's self-update installs it with the rest, so self-hosting it no longer means building from
  source (sc-9970).
- **Your passkeys, redesigned.** `/account/passkeys` lists each passkey as a row: its name (a new one is named after
  its device, never a date), a "This device" badge, one line of when it was added and last used, and Rename and Remove.
  Renaming is a field in the row and removing asks in the row: the sign-in pages use no browser pop-ups. The last
  passkey's Remove is off, saying why, Sign out everywhere sits apart below, and Back to your account returns to
  the account page.
