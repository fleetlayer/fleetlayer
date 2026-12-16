## The outside agents' door needs HTTPS from something in front of it

- **What it is:** the door for outside agents (`door_listen` in `control.yaml`) is a plain HTTP listener. A control
  plane that serves its own HTTPS with its built-in Let's Encrypt certificate ([tls.md](../tls.md)) doesn't put the
  door behind it. An outside agent in another company's app needs an `https://` address, so the door can't be reached
  from such a control plane as it is.
- **How it was solved:** for now, route `/door/` on a tunnel or reverse proxy that terminates TLS to the door's
  listener ([outside agents](../outside-agents.md#open-the-door)). tls.md says so since the 15 Dec docs sweep.
- **Where it lives now:** outside-agents.md and tls.md. The guide is "Connect an assistant in another company's app
  to your fleet": the tunnel path, the key shown once, the rule that names the agent, and what it can't do yet
  (answers back to it come with sc-12802).
