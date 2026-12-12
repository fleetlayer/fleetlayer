- **New Session needs no name or folder** (sc-12518). Someone who has just installed Fleetlayer had to type a name and
  a path on their computer before Start would work, and a new computer has no past folders to pick. Now
  `POST /v1/sessions/start` takes neither: with no name the session gets its harness and the machine's next number
  (`claude-1`, counted past every name that machine's sessions have had, so a message meant for an ended session never
  reaches a new one), and with no folder it works in `~/fleetlayer/<name>`, which the computer makes, private to its
  user. `GET /v1/sessions/start` says what each machine would use (`defaultTabs`, `defaultFolder`, `folderRoot`), and
  the dashboard's New session shows them as placeholders. A folder may also be given as `~/…`, the machine's home.
