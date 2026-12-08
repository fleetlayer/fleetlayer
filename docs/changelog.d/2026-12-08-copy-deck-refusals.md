- **Refusals read in plain words, from the copy deck.** A person refused in the dashboard or the phone apps reads
  "You can't start a session on laptop. If you need it, ask one of your fleet's admins." Before, it was "the machine
  laptop" and "this place's admins". The `access.denied` event that records a refusal, shown in the dashboard's
  Events, reads "Refused: notes on laptop can't use gpu on build" instead of "access control refused notes@laptop a
  use_tool to gpu@build". The words live in `copy.toml`'s `[refusal]`. Agents still get the policy's own words.
