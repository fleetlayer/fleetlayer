- **A usage-limit menu drawn for another account no longer marks the session's account full** (sc-11562). Sessions
  stayed on Claude Code's usage-limit menu while one account had almost all its week left. Each session was
  registered on that account, but its menu was another account's. Every 30-minute retry still counted the registered
  account full, so every node saw it as spent. The node now reads when the menu says its limit resets and sends that
  with the question. A menu whose reset time matches none of the account's windows doesn't count the account full,
  and the session moves to the account with the most room. A menu whose reset time has passed is stale. A menu that was
  already up when the node started no longer counts as one shown at the restart.
