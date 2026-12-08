- **Each everyday command's `-h` is short, with examples first** (sc-11389). `fleetlayer session -h`, `msg`, `ask`,
  `watch`, `subscribe`, `lease`, `up`, `fleet`, `find` and `pages` open with a few examples, then one line for each
  subcommand and flag; `--help` still gives every description in full, and `--json` and `--socket`, which every
  command takes, are named once in `fleetlayer help --all`. Messages and hints that named `fleetlayer-control
  <command>` (the dashboard's, the approval and egress hints, the phone's sign-in screen) now say `fleetlayer admin
  <command>`.
