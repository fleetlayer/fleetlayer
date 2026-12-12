# Start here

Fleetlayer lets you see and answer every AI agent you run, on every computer, from one place. Getting there takes
three steps and two commands.

:::note[Coming soon]
Hosted Fleetlayer, so there's nothing to keep online yourself. [Join the waitlist](https://fleetlayer.ai/#waitlist).
:::

You need a Mac or Linux computer with Claude Code or Codex, running in [herdr](https://herdr.dev), tmux or
[Rex](rex.md) ([what else works](requirements.md)). Run `claude` once on that computer and sign in before you start.
Until then, a session you start from your phone or the dashboard stops at Claude Code's welcome screens, which only
someone at the computer can answer.

## 1. Install it and start it

```sh
curl -fsSL https://fleetlayer.ai/install | sh
fleetlayer up
```

`fleetlayer up` finds the agents already running on this computer and starts everything else in the background. It
starts again whenever you log in. It ends with a QR code for connecting the Fleetlayer phone app.

## 2. Open the dashboard

Go to http://dashboard.localhost:7680. The first time, it asks for a login key: `fleetlayer status` shows where it is.
Every agent on this computer is listed, with what it's doing and whether it's waiting for you.

![The dashboard: what needs you, a question, a request to run a command and one to use a browser](/img/docs/overview-light.webp)
![The dashboard: what needs you, a question, a request to run a command and one to use a browser](/img/docs/overview-dark.webp)

## 3. Have two agents talk

Open two agents in two tabs, named `docs` and `api`. In `docs`, ask:

> Send a message to api asking which port its dev server uses.

The question arrives in `api`, labelled with who sent it, and the answer comes back the same way.

## Where to go next

- **[Answer your agents from your phone](guides/your-phone.md):** scan the QR code `fleetlayer up` prints, then
  paste the token `fleetlayer phone --token` prints into the app. On a computer reached through the relay, today's
  app needs Tailscale for now: the guide says why.
- **Add another computer:** a server, a second Mac or a VM ([the ten-minute walkthrough](walkthrough.md) links two).
- **See everything else it does:** [Features](features.md).
- **Have your agent set it up.** Point it at https://fleetlayer.ai/llms.txt, which has every page as Markdown.
- **Understand it first:** [how it fits together](concepts.md), [what installing it trusts](trust.md), or
  [setting each piece up by hand](manual-setup.md).
