- **A session left on Claude Code's usage-limit menu carries on once its account resets** (sc-11562). The node retried
  such sessions every 30 minutes. Each retry counted the session's account full again, even after its week had reset
  and the hub read it at 0%, so no session ever moved or resumed. Now a menu from before the reset doesn't count the
  account full. The node takes the menu down with "Stop and wait" and tells the session to carry on where it is. A limit
  met since the reset still counts the account full, and sessions still never move to the overflow account while
  it's held back.
