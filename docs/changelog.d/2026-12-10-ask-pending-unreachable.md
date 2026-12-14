- **Questions that can't be read are named, not hidden.** A linked machine whose questions plugin is restarting,
  broken or reporting a problem, or that has stopped reporting, showed no questions, the same as a machine with none.
  Now `fleetlayer ask pending` and the dashboard's Needs you page say "Questions on <machine> can't be read right now:
  <why>", with the one fix where it doesn't come back by itself (`unreachable: [{node, error, state}]` in `--json`; each
  node in the questions' fleet view has `questionsError` and `questionsState`). With nothing else waiting, Needs you then says "Nothing waiting from your other machines" (grey squares) rather than "All caught up". The view a machine reads now lists its nodes too, so the "Offline now" line works from the terminal (sc-12174).
