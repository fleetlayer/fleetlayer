## Joining a control plane someone else runs

- **What it is:** a node joining a hosted or shared control plane should mark it untrusted (`fleetlayer up --join …
  --untrusted`, the default for addresses under `fleetlayer.cloud`), and then some things work differently: no fleet
  instructions written, no role window `on_start` hooks, moves followed only until a restart, capped summary
  catch-ups, and events only for plugins that set `events_informational` (so no mail, Slack or machines events until
  events are signed). Nothing walks a reader through joining such a control plane and reading `fleetlayer status` afterwards.
- **How it was solved:** the behaviour is built (sc-10787) and each refusal shows in `fleetlayer status` for a day.
  The 8 Dec docs sweep added notes to the laptop, admin-window, security-email, node-services and monitoring guides.
- **Where it lives now:** access-control.md ("What an untrusted control plane can't make a node do"), link.md. Should
  become a guide: "Join a fleet someone else runs", from `--join` to a healthy `fleetlayer status`.
