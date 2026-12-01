# Fleetlayer

Manage your agents across every machine.

Fleetlayer connects the Claude Code and Codex sessions on your laptop, home server and VPS, under every Claude account
you use. They can message each other and share your signed-in browser, and you can answer them from your phone.

Free and open source (Apache 2.0): https://github.com/fleetlayer/fleetlayer. Works with herdr, tmux and Rex, and with
Claude Code, Codex, Gemini CLI, pi, OpenCode and Cursor's CLI. Many more coming soon.

## Claude Code is great until you add a second machine

One agent on one laptop works fine. Add a server, a second account or Codex, and your agents can't reach each other,
your browser or your files. Fleetlayer connects everything together and gives you a unified interface:

- **Your server's agent can't use the browser you're signed in to.** With Fleetlayer, any agent on any machine can use
  the Chrome on your Mac, signed in as you, in background tabs that leave yours alone.
  https://fleetlayer.ai/docs/guides/browser/
- **Sessions on different machines can't talk to each other.** Any agent can message any other by name:
  `fleetlayer msg send --to api@laptop "the staging deploy is done"`. https://fleetlayer.ai/docs/guides/day-to-day/
- **A CI failure lands in your inbox, and you pass it on.** Point your CI's webhook at Fleetlayer, and the result can go
  straight to the session that pushed the commit, which already knows the code. https://fleetlayer.ai/docs/guides/ci-results/
- **An account runs out halfway through a task.** Sign into each of your Claude accounts once and every machine can
  use it for a year. Every session can see how much each account has left. https://fleetlayer.ai/docs/guides/claude-accounts/
- **Artifacts only work for Claude, on one account.** Any agent can publish pages and small apps behind your own
  sign-in, and you chat with the agent that made a page from inside the page. https://fleetlayer.ai/docs/guides/pages/

One account on one laptop? Claude Code or Codex's own features may be all you need for now:
https://fleetlayer.ai/docs/claude-code/

## Check in from your phone

Your agents keep working while you're away from your desk. Fleetlayer's iPhone app shows every session on every
machine: who needs you, who's working, who's finished. Read a conversation with the tool calls folded away, answer a
question or a permission prompt, send a photo, or stop an agent that's gone the wrong way. Messages you send while an
agent works wait their turn, and you can still edit or withdraw them. The app is in TestFlight, and invites are open
to anyone: email hello@fleetlayer.ai. Android coming soon.

## Safe enough to leave running

Give each agent only what its job needs. Your agent can set the rules up for you, and you can turn off any of
them.

- **Keep an agent that reads email away from the others' rights.** Run it as its own Unix user. What it passes on
  arrives marked as outside data. https://fleetlayer.ai/docs/guides/untrusted-input/
- **Make risky steps wait for your yes.** Access rules decide which agent may message, start or type into which session,
  and an audit log records who did what. https://fleetlayer.ai/docs/access-control/
- **Secrets stay on your machines.** 1Password items reach only the roles you grant them to, and the control plane
  never stores them. https://fleetlayer.ai/docs/credentials/

## Keep everything you already use

Fleetlayer works with the session manager you already run (herdr, tmux or Rex), and you keep using your terminal
the way you do now. Your Claude sign-ins stay on your machines. Each piece is a separate program
you can move to another machine or swap for something else. https://fleetlayer.ai/docs/concepts/

## Set it up in one message

Paste this into Claude Code or Codex:

```
Set up Fleetlayer on this machine. The docs are at https://fleetlayer.ai/llms.txt
```

Or run it yourself on macOS or Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/fleetlayer/fleetlayer/main/install.sh | sh
fleetlayer up        # everything on this machine; status page at http://fleetlayer.localhost:7680
```

Start with everything on your laptop. When you add a server, move any piece there with one command.
https://fleetlayer.ai/docs/getting-started/

Fleetlayer is free to run on your own machines. It's early, so expect breaking changes (the changelog:
https://fleetlayer.ai/docs/changelog/). We're also building a hosted version with one-click setup.

Everything Fleetlayer does, with a link to each guide: https://fleetlayer.ai/docs/features/
