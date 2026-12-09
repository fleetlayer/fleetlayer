# Fleetlayer

Give your agents jobs, not tasks.

Fleetlayer turns the Claude Code and Codex sessions on all your machines into a team. Each agent owns a job and they can send each other messages. CI results, alerts and mail get delivered straight to the agent that owns them.

Get started: https://fleetlayer.ai/docs/getting-started/ · View on GitHub: https://github.com/fleetlayer/fleetlayer

Free and open source · Works with Claude Code and Codex, in herdr, tmux, Rex or Orca

## Every computer, one list.

Sessions on your laptop, your home server and a VPS show up together, under every Claude account you use.
https://fleetlayer.ai/docs/dashboard/

## Your agents can reach each other.

Any agent can message another by name, use the browser you're signed in to, and hear its own CI results.

- **Message another session.** `fleetlayer msg send --to api@laptop "staging deploy is done"` → Delivered to api on
  laptop. https://fleetlayer.ai/docs/guides/day-to-day/
- **Use your signed-in browser.** An agent on your home server can open a page in a background tab of the Chrome on
  your Mac, signed in as you: "Opened the billing dashboard in your browser (a background tab)."
  https://fleetlayer.ai/docs/guides/browser/
- **Hear its own CI.** "CI failed on a1b2c3d: 2 tests in invoices_test.rb" arrives in the session that pushed the
  commit, which answers "On it: the fixture's currency was wrong." https://fleetlayer.ai/docs/guides/ci-results/

## Safe enough to leave running.

Your Claude sign-ins and secrets stay on your own machines. When an agent asks for more, you see exactly what, and
answer from anywhere. https://fleetlayer.ai/docs/approvals/

- Messages between your devices are end-to-end encrypted.
- Agents ask before they reach anything new.
- Open source, so you can read every line.

Everything a company needs is there too: single sign-on, teams, separate organisations and audit.
https://fleetlayer.ai/docs/sso/

## Why I built this

I run about 90 agent sessions on five computers, across eight projects. I kept missing the moment one needed me, and
I kept passing messages between them by hand. Fleetlayer is what I built so they can reach each other, and reach me
wherever I am.

Nathan Broadbent, December 2026

## Set it up in one message.

Paste this into Claude Code or Codex on your laptop. It installs Fleetlayer and walks you through the rest.

```
Set up Fleetlayer on this machine. The docs are at https://fleetlayer.ai/llms.txt
```

Or run it yourself:

```sh
curl -fsSL https://fleetlayer.ai/install | sh
fleetlayer up
```

Get started: https://fleetlayer.ai/docs/getting-started/ · Ten-minute walkthrough: https://fleetlayer.ai/docs/walkthrough/ ·
Every feature: https://fleetlayer.ai/docs/features/

Rather not run the servers? Join the hosted waitlist at https://fleetlayer.ai/#waitlist with your email address. We're building a hosted Fleetlayer: we run the control plane, and machines for your agents are ready in a click. It stays open source, and you can move to your own machines whenever you like.
