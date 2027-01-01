- **On a plane that seals, the audit log keeps what a person typed by kind and size, not in words.** Where summaries
  or names are sealed (the plane's setting, or a node sealing its own names), a say, a prompt's answer, a form's
  answer, a slash command, a rename and a restart's reason are recorded as, for example, "say 24 characters" before
  the node types them. A start's first prompt is bound by a keyed hash and shown by its length only, since a plain
  hash of a short prompt can be guessed. An approval for such a start, asked just before the control plane restarts,
  is asked again after the restart (security, sc-11991).
