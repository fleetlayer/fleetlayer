- **`fleetlayer recover` replaces `fleetlayer plane root recover`** (sc-12003). The recovery kit's command no longer
  says "plane" or "root", and the kit, on the phone and from the command line, now prints it as it really runs
  (`fleetlayer recover --url … --kit-out new-recovery-kit.txt`; the line it printed before left out the required
  `--kit-out`). The kit's text leads with when to use it, then gives the phone and the computer each on their own line.
  The old name still works, hidden, for kits already saved ([fleet key](plane-root.md#recover)).
