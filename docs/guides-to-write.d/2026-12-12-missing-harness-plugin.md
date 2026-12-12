## A harness plugin missing from one machine

**What it is:** each harness (Claude Code, Codex, pi and the rest) needs its plugin on every machine that runs its
sessions. Without it the sessions still appear, through the terminal manager, but their transcripts, messages and
approvals can't reach Fleetlayer. A plugin that drops out of one machine's node.yaml (a config template, a hand edit)
leaves that machine looking almost normal. On one fleet it went unnoticed for eleven days, until someone opened a
Codex session waiting at an approval and couldn't read it.

**How it was solved:** the node compares the harnesses its sessions run with the harnesses its running plugins speak
for. When Fleetlayer has a plugin for a harness that none here speaks for, the node's health says so and names the
command to add, and each such session carries the same words to the phone app and the dashboard.

**Where it lives now:** docs/harnesses.md (Setting them up). It belongs in a guide to adding a machine and to moving a
setup between machines: check every harness you use has its plugin there.
