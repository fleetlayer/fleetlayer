- **An outside agent is one of its person's agents (sc-8177).** The policy treats `kiwi@muse` like the agents on
  Masha's machines. The default lets it reach what her agents reach, and lets her agents write to it. Rules that take
  in her agents (`*`, `*@*`, `owned-by:person:masha`, her teams and groups) take it in too. Reaching someone else's
  agents still takes a rule, as it does for her other agents. An outside agent still counts as reading untrusted
  input, so its messages arrive as outside data. Once its person has left, it counts as `outside`, the default
  reaches nothing for it and the door refuses its key.
