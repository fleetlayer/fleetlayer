- **Orca: a session started in Orca gets its first prompt.** The Orca add-on read Orca's answers to waiting for an
  agent and to typing into a terminal at the wrong level, so `fleetlayer session start --manager orca` gave up on the
  first prompt at once, and a refused or held-back message counted as delivered. Both now read Orca's answer as it
  sends it (sc-12040).
