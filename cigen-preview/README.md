# CI on cigen: a dry run

This branch tries [cigen](https://github.com/DocSpring/cigen) 0.4.0 on this repository's CI. It changes no workflow:
`.cigen/config.yml` describes nine of today's jobs, and this folder holds what cigen 0.4.0 makes of them. GitHub reads
workflows only from the root `.github/workflows/`, so the generated one here never runs.

- `generated/.github/workflows/ci.yml`: the workflow cigen writes, with a planner job (`cigen_plan`) and a gate job
  (`cigen_gate`).
- `plan.txt` (`plan.json`): `cigen plan`, which jobs the planner would plan, and the key each one's pass is stored
  under.
- `explain/<job>.txt`: `cigen explain <job>`, every file the job's hash covers, and why.
- `validate.txt`: `cigen validate`, with the steps cigen can't read.

## The jobs

The config covers CI's seven jobs (`check`, `sync-tests`, `migrations`, `matrix`, `mobile-core`,
`mobile-android-core`, `chrome`) and the macOS and Approve (macOS) workflows' jobs (`macos-keychain`, `approve-mac`),
each with today's runner, steps and timeout. The path filters and the `changes` job become each job's `inputs`. cigen
adds the lockfiles, `rust-toolchain.toml`, the scripts each step names and the job's own definition to its hash.

The `rust` module replaces `dtolnay/rust-toolchain` and `Swatinem/rust-cache`. It saves the cache only on main, as the
hand-written `save-if` does today.

## What the planner does with them

**Planned (skip when their hash already passed): 5 of 9.**
- `sync-tests`: its four crates.
- `matrix`: `plugins/matrix` and the two crates it uses.
- `mobile-core`: `apps/mobile/core` and the pinned Swift image.
- `chrome`: the extension, the dashboard and the web files it loads.
- `macos-keychain`: the macOS workflow's paths.

In the last two days of runs these are where most of the saving is. `sync-tests` alone accounts for over 1,000 of the
minutes saved on pull requests and in merge groups.

**Always run: 4 of 9.** cigen's strict reader refuses a step it can't follow, and a job with one always runs, which is
safe but saves nothing:

| Job | Steps cigen can't follow | What would let it plan the job |
| --- | --- | --- |
| `check` | `echo … \| sha256sum -c`; `command -v tmux \|\| …`; `scripts/collect-skills "$RUNNER_TEMP/skills"`; `python3 -c 'import yaml' \|\| pip install …` | a `vouch:` on the steps that run no project file, or each one in a script file the step names |
| `migrations` | `scripts/check-migrations "${{ github.event… }}"` | the SHA through the step's `env:`. It still compares against the event's base, so it should stay unplanned |
| `mobile-android-core` | `docker run -v "$PWD/…"`; a `grep` into `$GITHUB_OUTPUT` | a `vouch:`, or the commands in a script file |
| `approve-mac` | `curl … install.sh \| sh` (the VisualCI CLI) | the CLI from a pinned release with its checksum |

Some of these are cigen gaps, not problems in this repository's steps. `sha256sum -c` only reads its pipe, and `command
-v` runs nothing. They're reported to cigen as https://github.com/DocSpring/cigen/issues/613, and the misleading reason `cigen plan` gives for these jobs ("a job it needs always runs") as https://github.com/DocSpring/cigen/issues/614.

## Before a switch

- **`check` is the long pole.** Planning it needs the four steps above settled. It hashes the whole Rust workspace,
  so even once planned it would skip least.
- **Gate:** `cigen_gate` would replace `required` as the one check main's ruleset and the merge queue require, in
  the same PR that lands the workflow.
- **Not yet in this config:** the Mobile workflow's two jobs and the three screenshot workflows. The Android and iPhone
  screenshot workflows' VisualCI `unchanged` jobs need a stand-in for a skipped job, which is on cigen's main branch
  and not yet released.

## Reproduce it

```sh
cigen validate
cigen generate --config .cigen --output cigen-preview/generated
cigen plan --config .cigen
cigen explain sync-tests --config .cigen
```
