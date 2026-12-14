## A resumed Claude Code session fails to start in herdr after 30 seconds

- **What it is:** `herdr tab create --agent claude` waits 30 seconds for the agent's ready screen unless you pass
  `--timeout`. A resume of a long transcript, or any start just after the machine or herdr restarted, can still be
  drawing Claude Code's first screen then: the pane shows only the empty frame of its welcome box. herdr answers
  "the agent started, but its screen never showed it ready for input", and a script that closes the tab on that error
  kills a start that was only slow. A resume of a session Claude Code doesn't have fails with the same error, so
  passing a long `--timeout` makes every bad resume wait the full time too.
- **How it was solved:** keep herdr's short wait, then look at the pane. While herdr still lists the agent there
  (working, or not yet readable) or the screen has no words on it (blank, or only box-drawing characters), keep
  waiting, up to about two minutes in all. An agent that exited shows the shell's prompt and its own error, so that
  start still fails at once. Anything that closes a session to resume it (an account move, a restart) should also try
  the resume again once, and say loudly when it still fails, with the command that resumes the session.
- **Where it lives now:** the herdr plugin (`ready_after_slow_start` in `plugins/herdr/src/herdr.rs`), the account
  move in `crates/fleetlayer-node/src/accounts.rs`, and [Events](../events.md#sessions-a-move-left-closed-accounts).
  It belongs in the herdr guide, under starting and resuming sessions.
