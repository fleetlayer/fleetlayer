- **An Orca agent no longer goes missing from the fleet after the Orca plugin restarts.** When the node read the
  plugin's list before Orca answered, the agent stayed unlisted until something else changed in Orca. The plugin's
  first look now has the node read the list again.
