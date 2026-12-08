- **Sessions start and resume in Orca (sc-10998).** `fleetlayer session start --manager orca` opens a new background
  tab in the Orca worktree that holds the folder, running the agent with your Fleetlayer settings for it, names it
  after the session, and types the first prompt once Orca sees the agent ready. Resume works the same way. `fleetlayer
  up` adds the Orca plugin when Orca has run on the computer ([fleetlayer-orca](plugins/orca.md)).
