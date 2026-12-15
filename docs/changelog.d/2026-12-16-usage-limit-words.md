- **Agents no longer read a session at its usage limit as waiting on its person (sc-13011).** A message to it was
  refused with "waiting on its person: a question: \"What do you want to do?\"", and a coordinator passed that on to
  the person as a question. The refusal now says the session is stopped at its usage limit and carries on by itself,
  and `--queue` leaves the message for then. `fleetlayer fleet`, `fleetlayer sessions` and the MCP `fleet` tool list it
  as `limited`. A parent that asked for `--notify blocked` isn't told about it.
