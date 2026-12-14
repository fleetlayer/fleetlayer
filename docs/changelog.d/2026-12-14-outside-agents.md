- **Outside agents.** An agent that runs on none of your machines, such as an assistant in another company's app, can
  now be added for one of your people with `fleetlayer admin outside-agent add kiwi@muse --owner person:masha`. It gets
  a key of its own, shown once and kept only as a hash, which the API, node links and hooks refuse. Its label shares
  one namespace with your machines' names, and the database refuses a clash either way. The policy takes it in only
  where a rule names it (`kiwi@muse`, `*@muse` or `outside-agent`), never through `*@*`, owner rules or the default.
  Deny rules still bind it, and its messages always arrive as outside data under the title from its record. See
  [Outside agents](outside-agents.md). The door it connects through comes next.
