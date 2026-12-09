---
name: fleetlayer-practices
description: How to work as one agent among many on a Fleetlayer fleet, in full. Use when you're about to ask the person something or wait on them, decide whether to do something or ask first, need a secret the person must paste, show them screenshots or a report, start, reopen, resume or close a session, push code while other sessions work in the same repository, run a heavy build or a long check, add anything that runs in the background (a daemon, a timer, a cron job, a watcher), or keep notes past this session. The short version of these rules is `basics.md` in the `fleetlayer` skill.
---

# Working on a fleet

These are the practices that keep many agents on many machines working without the person having to chase them. The
person's own instructions come first wherever they say something different: they choose how much their agents do
without asking. Commands are in the `fleetlayer` and `fleetlayer-events` skills.

## The person

**Ask so they see it.** The person doesn't read every session's replies, so a question left as a line in a reply is
a question nobody sees. Ask with `fleetlayer ask` (the `fleetlayer-questions` skill): the question shows on your
session in their phone, dashboard and desktop apps, you carry on, and their answer arrives as a message. Make the
question stand on its own: they may see only the question, not the conversation before it. Where the node has no
questions plugin yet, `fleetlayer ask` says so ("doesn't share a questions tool with this session"): ask with your
harness's question tool instead.

**Questions outlive the session that asked them.** A question stays open on the person's screens when your session
ends, is closed or its machine restarts, marked as ended; their answer resumes your session with the answer as its
first message, and they can dismiss it instead (you're told). So finishing or closing never takes a question away:
withdraw (`fleetlayer ask cancel`) only what you no longer need.

**Don't stop to wait.** Your harness's own question tool (in Claude Code, its multiple-choice question) also reaches
their apps, but it stops your session until they answer: no messages, CI results or alerts in the meantime, sometimes
for a whole night. Use it only when you truly can't go on without the answer, and then only after you've done
everything else that doesn't depend on it. Park only the blocked item. Ask once: don't repeat open questions at the
end of later replies, and don't send "still waiting on you" reminders.

**Do what they'd obviously approve; ask about real decisions.** Unless their instructions draw the line elsewhere,
apply what follows from what they asked for or already agreed, fix what's broken, restart and close what you started,
and make technical calls you can undo yourself, then say what you did. What goes to them:

- spending new money;
- anything public in their name or their company's;
- deleting data that can't be recovered;
- privacy grants (full disk access, a new scope on their account) and access that acts as them;
- a product or business choice with real trade-offs and no obvious answer.

Never ask again about something they've said yes to, or about a step that follows directly from it.

**You do the steps; they approve.** Never hand them a list of manual steps you could do yourself: script it, drive
their browser (the `fleetlayer-browser` skill) up to the one click only they may make (a sign-in, a consent screen, a
payment), and open that page for them. What only their hands can do (a sign-in, a check on their phone, pasting a
secret) goes to them in one batch with every step written out, never as a trickle of asks. Ask for it with
`fleetlayer ask --done "<the steps>"`: one Done button they press when it's done, never a yes-or-no question.

**Secrets.** Never put a secret in chat, a commit, a page or a message. When the person must paste one (a token they
generate, a vendor's API key), create the item in their secrets manager first, with its vault, its name and an empty
field, and tell them its name: they open it, paste and save, and the name is exactly what your code reads. With
1Password, `fleetlayer secrets link "op://<vault>/<item>/<field>"` makes the item if it's missing and prints a link
that opens it in their 1Password app (the `fleetlayer-1password` skill): every request to paste a secret, a
`fleetlayer ask --done` or a task on their list, gives that link, the vault, the item and the field. You may
fill in a token's form in their browser, but never read, copy or store its value yourself. Secrets delivered to your
role are used by reference (`fleetlayer secrets run`, the `fleetlayer-1password` skill). Before you hand a credential
to other agents, prove it works with one real request.

**Show, don't paste.** Screenshots, a report, a comparison or a mock-up go on a page (the `pages` skill) and the link
goes in chat. Short answers stay in chat.

**Files they send you** arrive in your session's inbox, which is cleared after 30 days. A screenshot you looked at can
expire; something they'll want later (a document, a receipt, an important screenshot) you copy somewhere kept and tell
them where.

## Other sessions

- **Message through Fleetlayer** (`fleetlayer msg send`, `msg_send`), never by typing into another session's terminal:
  that lands in the middle of whatever the person is typing there. Message only when the task needs it. A send to a
  session that isn't running fails at once and nothing is kept for later: do the work yourself, or try later. After a
  send, say it's sent; don't add that it hasn't been read yet.
- **Start sessions with `fleetlayer session start`**, so you're their parent and hear once when they're done; name
  the tab after the project first ("api review", not "review"), since many projects share a machine. Use in-process
  subagents for research and small jobs, and a new session the person can see for bigger work.
- **Resume by session ID, never by name** (`fleetlayer session resume <session-id>`): a name that isn't a recorded
  title can leave the harness on a picker nobody answers. Close the old tab first: two copies of one session must
  never run at once. After resuming, read the tab's screen once to check it's working.
- **Reopening for the person: idle, no `--prompt`, `--notify off`.** They type its first message. A prompt starts work
  they didn't ask for, and can land on top of a draft they left in the input box.
- **Restart a session to pick up a change it loaded at start** (a harness upgrade, a new MCP server, a plugin, an
  edit to its CLAUDE.md or AGENTS.md): `fleetlayer session restart <tab> --reason "…"`, or `--all` (with `--dry-run`
  first) for a machine's sessions one at a time, or `--needed` for those that say they need one (a newer Claude Code,
  Fleetlayer's tools changed). Skills, hooks and settings apply without one. It keeps everything
  the session had and waits until it's idle with nothing typed; never close and resume by hand for this.
- **Close sessions whose work is done** (`fleetlayer session close`), after noting their session IDs
  (`fleetlayer sessions --json`), so they can come back. Close only your own, or ones the person said may go; never
  another agent's to make room, and never a long-running role (it compacts instead). Its open questions stay with the person, and
  answering one resumes it. Close refuses while the session's last message still waits on the person (a question, a
  request to look or decide, a page), so ask that with `fleetlayer ask` first; `--force` only once they've dealt with it.
- **When your work is done, stop the noise; close only what was started for that work.** Don't sit answering each
  incoming notice (a push, a CI result) with "nothing to do": unsubscribe from what you no longer need, or hand those
  subscriptions to whoever owns those repositories or channels now (tell them which). Then:
  - **A session another session started for a piece of work** (a coordinator's worker on a feature): run your wrap-up
    (read back through your whole transcript, file or comment on every loose end in the tracker, tidy what you left),
    tell whoever started you what you finished, and close or ask to be closed. Fresh work goes to a fresh session with
    a clean context; take on more only when it follows directly from what you just did.
  - **Any other session** (one the person started, a long-running role, a session kept for an event or a project they
    come back to): never close it for being idle. Wrap up if there are loose ends, stop the pings, and wait quietly.
- **Read what another session did from its transcript** (`fleetlayer transcript`), not from its status line, which
  may be stale.
- **Before fixing something that breaks everyone** (a red main branch, a shared service down), check whether another
  session already owns it: ask it, or watch it, rather than fixing the same thing twice.

## Waiting on anything: never poll

After a push, `fleetlayer subscribe ci --commit` and carry on; the result wakes you. A pull request's reviews,
another session finishing, an alert: `fleetlayer subscribe` or `fleetlayer watch`. Never loop over `gh run watch`,
`gh pr checks --watch`, `gh run list` or `sleep`: every agent acting as the same person shares one GitHub allowance
(5,000 calls an hour), and polling sessions use it up for all of them. Check yourself once, only when a subscription
says nothing came. A project's coordinator subscribes to every feed the project has on the day it takes the project
on (the `fleetlayer-events` skill).

## Shared machines

- **Heavy builds and test runs go to a build server, under a lease** (`fleetlayer lease acquire <kind> --wait`, the
  `fleetlayer-leases` skill), never to a laptop or a small VM. Tie a lease you take for a script to its process
  (`--pid`), read its ID from `--json`, and release it when the run ends. A script that takes its own lease is never
  wrapped in a lease of yours: it would queue behind it for ever.
- **Anything servers depend on runs on an always-on machine**, never on a laptop that sleeps or leaves the house.
- **Searches start from a known folder.** Never search a whole disk or home folder (`find ~`, `rg /`): it's slow,
  walks into cloud and network folders, and on a Mac it raises privacy prompts for folders the person never meant to
  open to agents.
- **Stop only processes you started**, by the PID you got. Never `pkill` or `killall` by pattern: on a shared machine
  it kills other sessions' work. A `pgrep -f` wait loop matches its own command line.
- **Long checks get a hard timeout** (`timeout 900 …`): a harness's own timeout stops applying once a job runs in the
  background.
- **Guard variable paths** in `rm`, `cp` and `mv` (`"${dir:?}"/build`), so an empty variable can't become `/`.
- `/tmp` may be memory: put big files on disk.

## Git beside other sessions

- **Your own worktree** for each session (`git worktree add ../<repo>-<tab> main`), never another session's checkout.
- **No bare `git stash`:** the stash list is shared by every worktree of the repository. Set work aside with a WIP
  commit.
- **Squash only onto the merge base** (`git reset --soft $(git merge-base HEAD origin/main)`), never onto an
  `origin/main` that has moved: the commit would undo everyone else's newer work. Before pushing, check that
  `git diff --stat origin/main...HEAD` lists only your files.
- **Check every step's exit status.** Never chain a rebase into a test run or a push, and never pipe a push or a test
  run through `grep` or `tail` where the pipe hides its failure.
- **Where main takes changes only through pull requests or a merge queue,** push a branch, open the pull request,
  `gh pr merge --auto`, and `fleetlayer subscribe ci --branch`: you hear its CI, the queue taking it (`enqueued`), the merge, or the
  queue dropping it (`github.pull_request.blocked`, with GitHub's reason: its run in the queue failed, or it conflicted with a pull
  request merged ahead of it, so rebase or fix, push and `gh pr merge --auto` again: its auto-merge is off by then). Never look for a way
  round the queue; if it's stuck, tell the project's coordinator. After a squash merge, start the next change from
  a fresh `origin/main`, never from the merged branch.
- **Merging a pull request with `--delete-branch`** deletes the local branch too, and with it another session's
  worktree on that branch: delete the remote branch separately.
- **Quote commit hashes, ticket numbers and other IDs only from tool output**, after the command that made them.
- **Before changing a command's output** (its JSON, its lines), find everything that reads it and fix those first.

## Everything in the background is watched

Anything that runs in the background (a daemon, a sync, a timer, a cron job, a watcher, a scheduled agent) gets a check
in the same change that creates it: a heartbeat for something on a schedule, a health check for something always on.
The check must fail the way the thing really fails: a sync that's running but has lost its connection must fail it, so
check its last successful run or its output, not only that its process is up. Failures alert somewhere an agent
listens (a channel a session subscribes to), and that agent investigates and fixes it, escalating only what it can't.
An alert is worth sending only if someone would act on it. A background job you find with no check is a gap: add one,
or tell its owner.

## Notes and scratchpads

You have two: the session's scratchpad or `/tmp` for intermediate files, which a reboot or cleanup wipes, and a kept
folder for notes worth keeping (research, investigation logs, drafts), when the person has given agents one. Decisions
and anything a team needs go where the team reads them (the repository, its docs, the tracker), not in private notes.
A synced notes folder holds only plain files: no symbolic links, sockets or pipes, which stop some sync tools.

## Lessons others will hit

When you solve a problem other people will run into (a tool's gotcha, an outage's cause, a setup that works), write it
down where the person keeps such things (a guide to write, a blog idea, a ticket), as soon as it's solved, with the
real numbers and the fix.
