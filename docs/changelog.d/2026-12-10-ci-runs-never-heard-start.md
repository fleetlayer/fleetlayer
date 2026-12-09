- **A commit's CI is waited for even when its start was never heard.** GitHub tells of each run's start once, and a
  delivery that fails (as every one did while the control plane restarted) isn't sent again. A run that then waited in
  line behind another of its workflow said nothing until it started, so `fleetlayer subscribe ci --commit` could end
  with "done" listing the quick workflows and never hear CI itself. Now, when a commit subscription finds nothing
  pending though results are in, the agent's node asks GitHub once which of the commit's runs are still going, and the
  subscription waits for them too; a commit's summary also names any GitHub still has going, with the command to wait
  for them. One request each, anonymous for a public repository or with the machine's own `gh` sign-in (sc-11846).
