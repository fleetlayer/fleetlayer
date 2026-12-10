- **A session waiting on you without asking is nudged to ask.** When the summaries plugin reads a session's newest
  turn as waiting on its person (a question, a draft or PR for their yes) with no `fleetlayer ask` open and no prompt
  showing, it sends the session one message, once per idle stretch, so the question reaches Needs you. It needs the
  plugin's new `message.send` grant; `nudge_unasked: false` turns it off and `nudge_after_seconds` sets the wait
  (sc-12096).
