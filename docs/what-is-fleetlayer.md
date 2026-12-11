# What is Fleetlayer?

Fleetlayer lets people chat with AI agents that run on their own computers, from a phone or a browser, wherever they
are. Pick the version that fits you.

<!-- tabs -->

## Standard

<!-- film: everyday -->

### What it is

Someone in your family or at work runs AI agents on their computers. An agent is an AI assistant like Claude or
ChatGPT that can also do the work you ask for: build an app, look through a pile of documents, compare prices on a
few websites, or write up a plan and show it to you as a page you can read.

These agents keep working after you put your phone down. Fleetlayer is what lets you reach them. You can open the
Fleetlayer app on your phone, see what each of your agents is doing, and type a message to one of them, the same way
you'd text a person.

You were invited so you can have your own agents on these computers, or chat with ones someone shares with you.

### What you can do with it

- Ask an agent for something before you leave the house, and read what it found on the bus.
- Take a photo of a recipe, a receipt or a sketch of an app screen, and send it to an agent as part of your message.
- When an agent needs an answer from you ("Should the shopping list be sorted by aisle?"), the app shows it at the top
  of the list, and you answer with a tap or a sentence.
- When an agent makes a page for you (a plan, a comparison, a design), you can read it in your browser, and ask the
  agent for changes right there on the page.
- Share a conversation with the person who invited you when you'd like their help with it, from Fleetlayer's web
  page, and stop sharing it whenever you like.

### What's private

Your agents and their conversations are yours. Other people who use the same Fleetlayer don't see them, or even
their names, unless you share one with them.

The person who invited you looks after the computers your agents run on, so ask them how they've set things up for
you. Nothing goes to the company that makes Fleetlayer: it runs on their computers, and the phone app sends only crash
reports, which you can stop in its settings.

You sign in with a passkey, which your phone or computer keeps for you. There's no password to remember or to give
away, and nobody can sign in as you without your device.

### What happens next

1. **Make your passkey.** Open the invite link you were sent, type the name people will see, and press "Make my
   passkey". Your phone or computer asks for your face, fingerprint or code, and saves the passkey.
2. **Get the phone app.** Install Fleetlayer from the [App Store](https://apps.apple.com/app/fleetlayer/id6841242922)
   or [Google Play](https://play.google.com/store/apps/details?id=ai.fleetlayer.app). The page you land on after making your passkey shows your fleet's address, with a button
   that opens it in the app (or a QR code to scan with your phone's camera, if you're on a computer). Type the address
   in if the app asks for it, and sign in with your passkey. If the page sends you to the dashboard instead, your
   fleet is reached through Fleetlayer's relay, which today's app can't use safely yet: ask the person who invited you
   to connect your phone with Tailscale.
3. **Say hello to your first agent.** The person who invited you will usually have started one for you. Open it in
   the app and tell it what you'd like help with, in your own words. You don't need special commands.

If something doesn't work, the person who invited you can see what's set up and fix it.

## Technical

<!-- film: technical -->

### What it is

Fleetlayer connects the agent sessions you already run (Claude Code, Codex and others, in herdr, tmux, Rex or Orca) on
every machine you use into one fleet. Agents can message each other and use shared tools, and people can watch,
answer and steer them from the dashboard and the phone app, under an access policy you control. It's free and open
source (Apache 2.0), and you run all of it yourself.

### The pieces

- **The control plane**, one per fleet: a single program with a SQLite database. It knows every node and session,
  relays messages and events, checks every request against the access policy, and writes each decision to an audit
  log.
- **A node** on each machine, or on each Unix user of a shared machine. It keeps one outbound connection to the
  control plane, starts the plugins, delivers messages into sessions and updates itself from releases.
- **Sessions**, named `<tab>@<node>` (`planning@laptop`). The tab is the session's name in its session manager.
- **Plugins**, separate programs a node talks to over JSON-RPC: session managers, harness integrations, shared tools
  (your signed-in browser, your Mac's screenshots), pages, sign-in, summaries and more.
- **People**, signed in with passkeys through the sign-in service (or your company's OpenID Connect provider), each
  with their own devices: the phone app, the Mac app, browsers.

[How it fits together](concepts.md) explains each piece and how a message travels.

### Who sees what

- Each household or company is a **tenant**, with its own members, teams, policy and audit log. Data never crosses
  tenants.
- Machines have **owners**, a person or a team, and a session on a machine belongs to its owner. Other people don't
  see your sessions, not even their names, until you share one.
- The **access policy** decides which person or agent may read, attach to, message or start which session, and which
  tool each agent may use. Approvals make risky steps wait for a person's Face ID or Touch ID.
- **Secrets never touch the control plane.** Tokens are encrypted end to end, to each machine's own key, so
  the control plane passes them on without being able to read them. Session summaries, transcripts and the names of
  the sessions messages go to can be encrypted the same way, so a control plane someone else runs can route them without
  reading them ([Sealed envelopes](envelopes.md)).
- Admins are trusted. Privacy between people comes from who owns what, and whoever runs a machine can reach what's
  on it, so tell the people you invite how you've set things up for them.

### Inviting someone

```sh
fleetlayer admin --tenant home invite add --handle alex --role member
```

The command prints a link that's good for seven days. They open it, make a passkey, and land on a page that links
here. Give their devices or a machine an owner so their agents count as theirs (`--node <machine>` on the invite
hands a machine over when they join), and set the policy for what they may do. [A household and a company](guides/household-and-company.md) walks through it, and [One sign-in for your
services](guides/sign-in.md) sets up the sign-in service.

### It fits what you already use

Fleetlayer never replaces your terminal, your session manager or your agent: herdr's own apps, your terminals and
tmux keep working as before. Each piece keeps its state in one folder and its settings in one file, so you can start
with everything on your laptop (`fleetlayer up`) and move any piece to a server later with one command. [Start
here](getting-started.md) takes a few minutes.

<!-- /tabs -->
