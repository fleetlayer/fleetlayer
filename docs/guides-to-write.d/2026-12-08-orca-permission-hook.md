## Bypass stopped working after installing Orca

**What it is:** Orca, the agent IDE, adds its own Claude Code hooks to `~/.claude/settings.json` (or to
`$CLAUDE_CONFIG_DIR/settings.json`), among them a `PermissionRequest` hook running `~/.orca/agent-hooks/claude-hook.sh`.
Claude Code switches `CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS` off in any session whose settings carry a
`PermissionRequest` hook. Every Claude Code session using that settings file is affected, including sessions outside
Orca (herdr, tmux, plain terminals): a fleet where the person trusted some agents with the setting starts seeing
permission prompts again, with no message saying why. Orca's hook itself answers `{}` at once outside its
orchestration workers, so it isn't the hook's answer that brings the prompts back. Its presence is enough.

**How it was solved:** Fleetlayer installs no `PermissionRequest` hook (the Claude Code plugin retired its own on 1 Dec
2026 for the same reason), and never removes another program's: taking Orca's out would switch off what Orca does with
it, and nothing Fleetlayer installs may switch off an option the person enabled. The Orca plugin reports
`orcaPermissionRequestHook: true` in its status reading when Orca's hook is there. The choice is the person's: keep
Orca's hook (and the prompts), or give the agents that need the setting a Claude Code config folder of their own
(`CLAUDE_CONFIG_DIR`), one Orca's
hook isn't written to.

Also worth saying in the same guide: Orca starts agents with `--dangerously-skip-permissions` by default (its Agent
permissions setting, `full-access`), so a person moving from Orca to Fleetlayer sees prompts they never saw in Orca.
Change Orca's setting to Ask to get the same behaviour in both.

**Where it lives now:** `docs/plugins/orca.md` ("Approvals and Orca's permission settings"),
`plugins/orca/src/orca.rs` (`orca_permission_hook`), `plugins/claude-code/src/hooks.rs` (why there's no
PermissionRequest hook). It should become a section of the approvals guide, and of a "Fleetlayer with Orca" guide.
