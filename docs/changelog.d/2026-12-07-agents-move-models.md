- **Agents can move a running session to another model.** `fleetlayer session model <tab>@<node> <model>` switches a
  Claude Code session through its own model menu, for that session only, as the phone and the dashboard do for a
  person. The access policy decides it as a close of the session, so a session's starter and whoever may close it may
  move it (the default policy asks first); `POST /v1/sessions/act` takes `action: "set_model"` from a service too.
