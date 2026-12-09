# Instructions that follow your agents to every machine

Every agent starts each session from its instructions: a global file for everything it does, and the project's own
`AGENTS.md` or `CLAUDE.md`. With one machine, one global file is enough. With a laptop, a server and a VM for agents,
the same file is mostly right everywhere and slightly wrong on each: the server has no browser, the VM can't use Touch
ID, the laptop reaches the others differently. Agents either get told things that aren't true where they run, or you
keep several copies that drift apart.

Fleetlayer can keep the shared part for you: set the fleet's instructions once on the control plane, and every node
writes them where its agents read their global instructions ([Fleet instructions](#fleet-instructions), below). The
rest of this guide covers three habits the author's fleet runs on, each small, each written into the global
instructions so every agent follows it without being reminded:

- **One shared global file, plus one file per machine** for what holds only there.
- **Two scratchpads per agent:** one that's wiped, one that's kept.
- **The agent creates the secrets item before you paste a secret in**, so your part takes seconds.

## Fleet instructions

The control plane keeps one text for every agent in the fleet, and each node writes it for the harnesses it has. An
admin sets it from a file:

```sh
fleetlayer admin instructions set fleet.md                       # everyone
fleetlayer admin instructions set build.md --for 'node:build-*'    # only nodes whose name matches
fleetlayer admin instructions show                               # the parts, their size, each node's version
fleetlayer admin instructions show --node build-1                # exactly what that node gets
fleetlayer admin instructions history                            # who changed what, newest first
fleetlayer admin instructions clear --for 'node:build-*'
```

Nodes online get a change within seconds; a node that was off gets it when it connects. A node gets `everyone` first
and then each `node:` part whose pattern matches its name, a blank line between. Every agent reads all of it in every
session, so the parts may hold 64 KB together, and `show` gives each part's size in bytes and about how many tokens it
costs.

On each node, Fleetlayer writes only files of its own, and only for the harnesses whose folder exists there:

| Harness | What Fleetlayer writes |
| --- | --- |
| Claude Code | `~/.claude/fleetlayer.md`, and a line `@~/.claude/fleetlayer.md` at the end of `~/.claude/CLAUDE.md` if it isn't already there |
| Gemini CLI | `~/.gemini/fleetlayer.md`, and a line `@./fleetlayer.md` at the end of `~/.gemini/GEMINI.md` the same way |
| Codex | a block between two marked lines at the end of `~/.codex/AGENTS.md` (Codex can't import a file) |

Your own text in those files is never moved or rewritten: the line goes after it, and you can move the line anywhere
you like afterwards (Fleetlayer looks for it before adding one). Nothing is written until an admin sets instructions.
Clearing every part, or `instructions: false` in a node's `node.yaml`, removes Fleetlayer's file and Codex's block,
leaving the rest of `AGENTS.md` byte for byte as it was. The import line stays, since an import of a missing file does
nothing; delete it by hand if you like. Don't edit Fleetlayer's copy: the next version replaces it. A node whose `node.yaml` marks its control plane `untrusted` (a hosted control plane) takes no fleet instructions from it at all, and leaves what's installed as it is ([untrusted control planes](../access-control.md#what-an-untrusted-control-plane-cant-make-a-node-do)).

**If you sync `~/.claude` between machines** (Syncthing, a dotfiles repo), leave `fleetlayer.md` out of the sync, the
way you'd leave out `CLAUDE.this-machine.md`: each node writes its own, and a node with its own `node:` part writes
different text from the others, so a shared copy would flip between versions and can make sync conflict files. With
Syncthing that's a line in the folder's `.stignore`:

```text
fleetlayer.md
```

The import line in a shared `CLAUDE.md` is fine: each node adds it only when it isn't there, looking again right before
writing, and never removes it, so a machine opting out doesn't take it from the others. A synced `~/.codex` has the
same problem with the block inside `AGENTS.md`, which can't be left out of the sync on its own: there, use only the
`everyone` part, or keep Codex's folder out of the sync.

The control plane keeps this text as it is, readable to whoever runs it, like your policy. Put no secrets in it.

A node still behind an hour after a version was set, while it's online, shows on the control plane's `/healthz` with
the reason.

### Proposing a change

Agents propose changes rather than edit anything: `fleetlayer instructions show` gives what applies on their node, and
`fleetlayer instructions propose --file new.md --why "…"` sends the whole new text of one part (`everyone`, or
`--part node:<their node>`). You approve or refuse it as you do other requests that need you, with Touch ID or Face ID
on an approver device, or your passkey: never with a click or a token alone, since the text goes to every agent. The
request shows:

- a banner first when the agent reads outside data, saying how: the access policy lists it as reading untrusted
  input, it's subscribed to or watches a channel's events (chat rooms, webhooks, CI, alerts), it gets a channel's
  events nobody subscribes to, or a subscription's event started it;
- who proposed it, the part, the version it was written against, and every agent who will read it;
- the agent's reason, labelled as its own words: one line of plain text, at most 500 characters;
- the change as a diff and the new text in full, built by the control plane from the stored texts.

Text with characters that don't show (Unicode tag characters, direction overrides, zero-width characters, a lone
carriage return) can't be proposed: agents would read what you don't see. `instructions set` warns about them too.
Everything but the reason is written by Fleetlayer, and the apps and pages say so. The phone and Mac apps show it in
its parts: the banner, the agent's reason marked as its own words, then under "From Fleetlayer" who proposed it, the
change with its added and removed lines marked, and the new text in full. A detail that doesn't read as those parts is
shown line for line, so nothing in it is ever left out.

Approving applies exactly that text as the next version, unless the part changed after the agent read it: then nothing
applies, and the agent is told to propose again against the new text. Only one of the tenant's admins can approve one.
The agent hears the outcome either way. `fleetlayer admin instructions proposals` lists what's waiting (`--all` for
every one, with what came of it).

Limits: an agent proposes for `everyone` or its own node only; a newer proposal from it for the same part replaces its
older one; ten a day per agent and twenty waiting in all; a proposal nobody decides lapses after 7 days.

**Agents that read outside data can't propose** unless you allow them, since text they read could be asking them to.
That's any of the ways listed for the banner above, so an agent subscribed to CI results counts too.
Allow one deliberately, by pattern:

```sh
fleetlayer admin instructions proposers allow 'inbox@mail-agent'     # or a policy term: role:triage
fleetlayer admin instructions proposers list
fleetlayer admin instructions proposers remove 'inbox@mail-agent'
```

Their proposals still carry the outside-data banner.

### Your own file

Agents can also propose changes to your own global `~/.claude/CLAUDE.md` on a machine, which an agent on another
machine can't otherwise reach. **It's off unless you add the grant yourself**, in that machine's node.yaml; no
command, page or agent can add one:

```yaml
identity: {issuer: https://signin.example.com}   # your sign-in service, where your approver devices are confirmed
own_instructions:
  - name: claude-global
    path: ~/.claude/CLAUDE.md
    person: <your person ID>                     # fleetlayer admin person list
    tenant: <your fleet's tenant ID>             # fleetlayer admin tenant list (the ID, not the slug)
```

An agent proposes the whole new text with `fleetlayer instructions propose --own claude-global@<node> --file new.md
--why "…"`. The request shows who proposed it, the file and machine, the agent's reason labelled as its own, the diff
from the file as it is on disk, and the new text in full. It comes to you, whether or not you're one of the fleet's
admins, and nobody else is asked: approve it with Touch ID or Face ID on your Mac or phone. A passkey or a click
doesn't apply it.

The machine that holds the file trusts nobody else's word for that approval. Before writing it checks:

- your device signed it, with a key your sign-in service pinned for you in that fleet and still counts (which it asks
  itself, at `identity.issuer`; a device removed from your account stops counting there);
- what you signed is exactly the request it would have built itself for this change, against the file as it is now,
  byte for byte (otherwise the proposal is stale: nothing is written, and the agent proposes again);
- the approval hasn't been used before.

Then it keeps the file as it was in `~/.local/state/fleetlayer/own-files/<name>/` (the last 20) and writes the new
text in one rename, keeping the file's permissions. `fleetlayer instructions restore claude-global` on that machine
puts the newest kept copy back (`--from <copy>` for an older one).

The control plane sees what's proposed: to build the request, it reads the file from that machine, and the request
it keeps shows the diff and the new text in full. Grant a file only if the control plane may read it, as it reads the
fleet's instructions; keep secrets out of it either way. A machine whose control plane it doesn't trust
(`control.untrusted`, the default under a hosted control plane) never shows the file to it, so proposals for it are refused there.

What's never changed this way, whatever node.yaml says: `CLAUDE.this-machine.md` (or any `*.this-machine.md`),
Fleetlayer's own `fleetlayer.md`, any file but Claude Code's `CLAUDE.md` for now, anything outside the home folder, and
a file reached through a symbolic link. Approving needs your own approver device, on your Mac or phone.

**If you sync `~/.claude` between machines**, grant the file on one machine only, the one whose copy you treat as the
original: a change written there reaches the others through the sync, and two machines writing it would make sync
conflicts. Agents on the machine itself run as you and can edit the file directly anyway; this is for agents
elsewhere.

**With file sync instead.** If you'd rather keep the shared instructions in a folder you edit by hand, encrypted end to
end so the control plane can't read them, publish them with file sync ([Keep notes, skills and instructions the same on
every machine](sync.md#2-skills-and-instructions-one-way-from-one-source)) and import them yourself, as section 1 shows.
Use one or the other for a given text, so agents don't read it twice.

## 1. A shared global file and a per-machine file

Keep the global instructions in one place and sync them to every machine (see [Keep notes, skills and instructions
the same on every machine](sync.md)). Next to them, each machine has its own file that the sync leaves out. For Claude
Code, that's `~/.claude/CLAUDE.md` everywhere, and `~/.claude/CLAUDE.this-machine.md` on each machine. The global file
pulls the machine's file in with Claude Code's import syntax, at the end:

```markdown
# This machine

Instructions that hold only on the machine you're running on:

@~/.claude/CLAUDE.this-machine.md
```

Leave the per-machine file out of the sync. With Syncthing, that's a line in the folder's `.stignore`:

```text
CLAUDE.this-machine.md
```

What goes in the per-machine file is whatever an agent would otherwise get wrong there:

- **What the machine can't do:** no browser, no Touch ID or keychain, no GUI; a small machine where builds go
  elsewhere ([Notes for agents that build software](agents-building-software.md)).
- **How to reach the rest of the fleet from here:** the node's name, which sessions are on this machine and which are
  reached with `fleetlayer msg send --to "<tab>@<node>"`.
- **Where things live here:** the notes vault, the shared folders, the secrets the machine may read.
- **Who to ask for what only a person can do:** on a server with no screen, a sign-in or a key touch becomes a task
  for the person, or a message to a session on their laptop.

Write the global file so it never names one machine. When a rule holds only somewhere, it goes in that machine's file.

The shared file is also where every agent learns it's on Fleetlayer and what it may use from here:
[Tell your agents about Fleetlayer](agents-know-fleetlayer.md) has the block to paste and the skills to install.

## 2. Two scratchpads per agent

Agents produce two kinds of files that aren't part of a project: intermediate files (a downloaded release, a test
database, screenshots before they're picked) and working notes worth keeping (an investigation log, research, a
checklist for a long job). Mixing them loses one or the other.

- **The wiped one:** `/tmp`, or the session's own scratch folder if the harness gives one. Anything there may be gone
  after a reboot, and that's fine.
- **The kept one:** a folder in your synced notes vault, named after the agent's role (`Agents/triage/`,
  `Agents/docs/`), or after its session's name when it has no role. It syncs to your other machines and your phone,
  survives reboots, and is there for the next session that takes the role over. Agents create it when they first need
  it.

Put both in the global instructions, with the rule for choosing: intermediate files go in the wiped one; anything the
agent, its successor or you would want next week goes in the kept one. Decisions and anything the team needs still
belong where the team looks (the repository, the issue tracker, the pull request), not in an agent's scratchpad.

## 3. Secrets you paste in: the agent makes the item first

Some secrets only a person can get: a token generated on a vendor's page, an API key from a dashboard. The slow part is
rarely the copy. It's opening the secrets manager, choosing the vault, creating the item, picking its type, naming it
and finding the right field, and then telling the agent where it went.

Have the agent do all of that first, with an empty field, and then tell you the item's name. With 1Password's command
line:

```sh
op item create --vault agents --category "API Credential" \
  --title cloudflare-site-deploy-token 'credential[concealed]=' \
  'notesPlain=Deploy token for the site (GitHub Actions secret CLOUDFLARE_API_TOKEN). Scope: Workers deploys only.'
```

A new item sits at the top of the vault's list, so you open it, press Edit and paste. The vault, the name and the field
are exactly what the agent's code reads, and the notes say what it's for and how narrow it should be.

The rules to give agents:

- **Create the item, then ask.** Never ask the person to create it, and never ask for the secret in chat.
- **Kebab-case names** that say what and where (`cloudflare-site-deploy-token`, not `token2`).
- **The right vault:** the one the agent's service account can read, so it can use the secret afterwards without
  asking again.
- **Ask once, with everything:** where to get the secret, what scope to give it, and the item's name.

When the agent's own credentials can make the secret (a token with permission to create narrower tokens), it should
make it itself, scoped as tightly as the job allows, and save it straight into the item without printing it.

## When it doesn't work

- **An agent on the server tries to open a browser or asks for Touch ID:** the per-machine file is missing that
  machine's limits, or the global file states something only true on the laptop. Move the rule into the right file.
- **A change to one machine's file appears on all of them:** the sync isn't leaving it out. Check the ignore list, and
  that the file's name matches it exactly.
- **Notes an agent needed are gone after a reboot:** it wrote them to the wiped scratchpad. Say in the global
  instructions which kind of file goes where.
