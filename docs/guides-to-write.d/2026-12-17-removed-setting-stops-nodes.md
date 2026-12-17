## A removed node.yaml setting stops every self-updating node that still names it

- **What it is:** a release removed an `update:` setting the signature check no longer needed. node.yaml refuses
  settings it doesn't know, so every self-updating node whose templated node.yaml still named it exited at start on the
  new build. The update trial rolled each one back after three starts. The heartbeat said only "started 3 times without
  becoming healthy", and nobody could reach the machine to read its log. One fleet's templates had been checked before
  the release; a second fleet's, run by another deployer, hadn't.
- **How it was solved:** the heartbeat now gives the error the last failed start gave. A build that can't read
  node.yaml, when the build before it can, goes back at its first start and names the setting. The release rule is to
  send a renamed or removed setting to every session that owns node.yaml templates, not only your own fleet's
  deployer. The fleet's own fix was one line in each template, which works on the old build too.
- **Where it lives now:** `update_trial::config_failed` and `start_failed`, `update::config_failed_at_start`;
  docs/guides/node-services.md (the trial); AGENTS.md (config changes). Guide: "Changing a config format under
  self-updating machines" (strict unknown fields, which deployers to tell, and checking their templates first).
