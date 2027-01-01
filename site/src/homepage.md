# Fleetlayer

The missing layer for your fleet of AI agents.

Fleetlayer connects the Claude Code and Codex sessions on all your machines to each other, and to your CI, alerts and
email. Open source, on hardware you own.

Free and open source (Apache 2.0): https://github.com/fleetlayer/fleetlayer. Works with herdr, tmux, Rex and Orca, and with
Claude Code, Codex, Gemini CLI, pi, OpenCode and Cursor's CLI. Hosted Fleetlayer is on the way: join the waitlist (below).

## Your agents can do the work. They just can't reach each other.

<!-- film: story -->

## Each agent owns one part of your work

Name a session after its job and leave it running. The one called billing remembers every invoice bug you've fixed, so
the next one goes straight to it. On a laptop, a home server and a VPS, you might run billing, homepage and mobile; ci,
triage and infra; deploy, errors and support.

## Work goes straight to the agent that owns it

CI results, alerts and mail reach the right agent within seconds, and nobody polls GitHub. A failed CI run goes to the
session that pushed the commit, a new production error to the one that owns errors, a customer's email to support. An
agent that needs another one sends it a message, on any of your machines:
`fleetlayer msg send --to deploy@vps "Fixed on main in 3f9c2e1. Ship it once CI passes."`
https://fleetlayer.ai/messaging/ · https://fleetlayer.ai/docs/guides/ci-results/

## Every agent can use what you're signed in to

An agent on your server can't see your browser, your screenshots or your other Claude accounts. With Fleetlayer, every
one of them can:

- **Your server's agent can't use the browser you're signed in to.** With Fleetlayer, any agent on any machine can use
  the Chrome on your Mac, signed in as you, in background tabs that leave yours alone.
  https://fleetlayer.ai/docs/guides/browser/
- **Sessions on different machines can't talk to each other.** Any agent can message any other by name:
  `fleetlayer msg send --to api@laptop "the staging deploy is done"`. https://fleetlayer.ai/docs/guides/day-to-day/
- **A CI failure lands in your inbox, and you pass it on.** Point your CI's webhook at Fleetlayer, and the result can go
  straight to the session that pushed the commit, which already knows the code. https://fleetlayer.ai/docs/guides/ci-results/
- **An account runs out halfway through a task.** Sign into each of your Claude accounts once and every machine can
  use it for a year. Every session can see how much each account has left. https://fleetlayer.ai/docs/guides/ai-accounts/
- **Artifacts only work for Claude, on one account.** Any agent can publish pages and small apps behind your own
  sign-in, and you chat with the agent that made a page from inside the page. https://fleetlayer.ai/docs/guides/pages/

One account on one laptop? Claude Code or Codex's own features may be all you need for now:
https://fleetlayer.ai/docs/claude-code/

## Know before the week runs out

With several accounts and a dozen agents, the week can run out a day before it resets, and you find out when an agent
stops halfway through a task. Fleetlayer shows how fast your agents are using each account, when they'll all run out
and when the first one comes back, and what the same work would cost at API prices. When the week won't last, it warns
you once, ahead of time. https://fleetlayer.ai/docs/usage/

When the week runs low:

- **Optional agents pause.** Give an agent a tier and it pauses itself when the week runs low, then carries on after
  the reset. https://fleetlayer.ai/docs/usage/#pausing-optional-sessions
- **An overflow account takes over.** Pick one account with extra usage. The agents you choose keep working on its extra
  usage once every account is spent, and you see what it spends. https://fleetlayer.ai/docs/usage/#an-overflow-account
- **Hand the work to Codex.** An agent can pass its task to Codex in the same tab, with a note on where it got to.
  https://fleetlayer.ai/docs/usage/#switching-a-session-to-another-agent

## Chat with any agent from your phone

Your agents keep working while you're away from your desk. Fleetlayer's phone app shows every session on every
machine: who needs you, who's working, who's finished. Read a conversation with the tool calls folded away, answer a
question or a permission prompt, send a photo, or stop an agent that's gone the wrong way. Messages you send while an
agent works wait their turn, and you can still edit or withdraw them. It's free on the
[App Store](https://apps.apple.com/app/fleetlayer/id6841242922) and [Google Play](https://play.google.com/store/apps/details?id=ai.fleetlayer.app).

## Approve from wherever you are

When an agent needs your yes, the request comes to you.

- **On your Mac:** Touch ID, with who's asking and why.
- **On your phone:** Face ID, under Needs you in the app.
- **In the dashboard:** from any browser you're signed in on.

Your device signs exactly the request it showed you, so an agent can't approve its own request.
https://fleetlayer.ai/docs/approvals/

## Built for teams

Fleetlayer works for a company as well as for one person, and we run our own company on it. Your team signs in with
your company's account, and each person, team and machine gets its own permissions.

- **Sign in with your company's account.** Your team signs in with Google Workspace, Okta, or any OpenID Connect provider.
  Add people to teams, and decide what each team's agents may do. https://fleetlayer.ai/docs/guides/sign-in/
- **Agents your whole team can use.** Run agents on your team's machines. Anyone you allow can type into their
  sessions, and the audit log records who typed each message. https://fleetlayer.ai/docs/access-control/
- **Work and home, kept apart.** You can belong to your company and to your own household at the same time. Each has its own agents and rules, and you choose which agents may work in both.
  https://fleetlayer.ai/docs/sso/

Your company's control plane can also connect to the one you run at home, so the agents you pair on each side can
message each other. https://fleetlayer.ai/docs/connected-fleets/

## Multiplayer AI agents

Share an agent with your team and everyone you allow can chat with it. Share a page with a teammate and they can ask its
agent for changes, or tag you with a question.

- **Chat with your team's agents.** Put an agent on your team's machine and anyone you allow can chat with it, from the
  dashboard or their phone. Each message tells the agent who sent it, so it knows whether David or Sam is asking.
  https://fleetlayer.ai/docs/guides/working-with-your-team/
- **Share a page with a teammate.** Pages your agents write are private to you until you share one. Share it with David
  and he can read it, and if you let him, ask the agent that wrote it for changes in the page's chat.
  https://fleetlayer.ai/docs/guides/working-with-your-team/#share-a-page-with-a-teammate
- **Tag a teammate.** Start a message in a page's chat with @nathan and it goes to Nathan, not the agent. With Slack
  connected, he gets a direct message with a link to the page.
  https://fleetlayer.ai/docs/guides/working-with-your-team/#tag-a-teammate

## Your keys stay on your own computers

Give each agent only what its job needs. Your agent can set the rules up for you, and every rule is optional.

- **Keep an agent that reads email away from the others' rights.** Run it as its own Unix user. What it passes on
  arrives marked as outside data. https://fleetlayer.ai/docs/guides/untrusted-input/
- **Make risky steps wait for your yes.** Access rules decide which agent may message, start or type into which session,
  and an audit log records who did what. https://fleetlayer.ai/docs/access-control/
- **Secrets stay on your machines.** 1Password items reach only the roles you grant them to, and the control plane
  never stores them. Mark one "ask each time" and every run that needs it waits for your Touch ID or Face ID. https://fleetlayer.ai/docs/credentials/
- **Keep your agents' work from the control plane.** Transcripts, summaries and session names can be encrypted end to end
  to your machines and your phone. https://fleetlayer.ai/docs/envelopes/

## See how your fleet fits together

The dashboard draws your fleet as an architecture diagram: every machine and the agents on it, the services that send
it webhooks, and how each of those deliveries is protected. A green line means Fleetlayer checks the sender's
signature, and an amber one means only a secret address protects it. Export it as SVG or PNG for a security review or a
SOC 2 report. It comes in three layouts: Cloud, Zones (with a table of every flow, for an audit) and Radial.
https://fleetlayer.ai/screenshots/

## Keep everything you already use

Fleetlayer works with the session manager you already run (herdr, tmux, Rex or Orca), and you keep using your terminal
the way you do now. Your Claude sign-ins stay on your machines. Each piece is a separate program
you can move to another machine or swap for something else. https://fleetlayer.ai/docs/concepts/

## Hosted Fleetlayer: join the waitlist

We're building a hosted version: we run the control plane for you, and managed machines for your agents are ready
in a click. Fleetlayer stays open source, and you can move to your own machines whenever you like.

Join the waitlist at https://fleetlayer.ai/#waitlist with your email address and, if you like, who it's for (just
you or your team). One email to confirm. Only news about hosted Fleetlayer; leave any time.

## Your agent sets it up for you

Paste this into Claude Code or Codex:

```
Set up Fleetlayer on this machine. The docs are at https://fleetlayer.ai/llms.txt
```

Or run it yourself on macOS or Linux:

```sh
curl -fsSL https://fleetlayer.ai/install | sh
fleetlayer up        # everything on this machine; status page at http://fleetlayer.localhost:7680
```

Start with everything on your laptop. When you add a server, move any piece there with one command.
https://fleetlayer.ai/docs/getting-started/

Fleetlayer is free to run on your own machines, with the enterprise features included (single sign-on, teams,
audit).

Everything Fleetlayer does, with a link to each guide: https://fleetlayer.ai/docs/features/
