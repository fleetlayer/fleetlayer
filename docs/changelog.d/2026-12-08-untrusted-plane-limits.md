- **Limits on what an untrusted control plane can make a node spend or hold back (sc-10787).** With
  `control.untrusted`, the plane gets at most `summaries: {catchups_per_hour: …}` catch-ups an hour (6 unless set),
  the main update channel waits for it at most three days before taking the newest signed build without it, a build
  that only failed to link to it is never held for good, and plugins that spend money or act for the person (machines,
  Slack's mentions and shares) get no events from it until events are signed. Plugins declare that with the new
  `acts_on_events` role ([What an untrusted control plane can't make a node
  do](access-control.md#what-an-untrusted-control-plane-cant-make-a-node-do)).
