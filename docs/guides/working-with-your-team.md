# Working with your team

Fleetlayer works for a team as well as for one person. This guide sets up the three things a team does together:
agents everyone can chat with, pages shared with a teammate, and tagging a teammate so a question reaches them.

You need the [sign-in service](sign-in.md) with your people in it (an invite each, or your company's Google Workspace or
other OpenID Connect provider), and a team for them:

```bash
fleetlayer admin team add engineering
fleetlayer admin team member engineering david
```

## Agents the whole team can chat with

A session on a machine your team owns is the team's: everyone in the team can chat with it from the
[dashboard](../dashboard.md) or [the Fleetlayer app on their phone](https://fleetlayer.ai/phone/), and close, resume or
stop it if you let them.

1. Make the machine the team's. Enrol its node with `--owner team:engineering`, or for one already enrolled:

   ```bash
   fleetlayer admin node owner team-server team:engineering
   ```

2. That's all it takes: the team's members may read its sessions, chat in them and start (or resume) them there by
   default, from the dashboard or the phone app. Answering their prompts, stopping or closing one, or opening them to
   people outside the team, takes a rule in the [access policy](../access-control.md):

   ```yaml
   allow:
     - who: team:engineering
       can: [answer, interrupt, close]
       to: "*@team-server"
   ```

3. Start the session there as usual (`fleetlayer session start` on that node, or from the dashboard). New Session on
   the dashboard and the phone never picks a team's machine for you: you choose it, and the form marks it shared and
   names who else can read and message sessions there.

**The agent knows who is speaking.** On a machine that isn't the speaker's own, every message a person sends through
Fleetlayer starts with a line naming them: `From David (the Fleetlayer app): can you rerun the flaky spec?`. Nobody
can leave it out, so one teammate's words never pass for another's, and the agent's Fleetlayer skill tells it to treat
each message as that person's, with that person's authority. The phone and the dashboard show the name over the
message. On your own machine your messages go in as you typed them.

## Share a page with a teammate

The pages your agents write are private: a space is read by the person or team that owns it. To show one page to a
teammate, open it, choose **Share**, and add them under **People**. They sign in and see that page, and nothing else in
the space. With the Slack plugin set up ([below](#tell-people-by-slack-and-email)), the bot sends them a message with the
page's link; otherwise send them the address the pane shows.

- **Can ask this page's agent for changes.** Tick it, and they can chat with the agent that wrote the page, from the
  page's chat only, to ask for changes. It does the work with your agent's tools, so tick it for someone you'd let ask
  your agent for that. Their messages reach the agent named, as above.
- **Agents can share too:** `fleetlayer pages share <space>/<folder> --with david [--chat]`. Fleetlayer's default
  approvals ask you first. To let each person's own agents share that person's pages, and no one else's, add to the
  policy:

  ```yaml
  only:
    - who: "*"
      can: share
      to: [owner]
  ```

- **It ends** when you remove it, when its time runs out, when the page's folder is deleted, or as soon as you may no
  longer share the page. A rule about the person (a `deny`) always wins over a share.

[Sharing a page with people](../plugins/pages.md#sharing-a-page-with-people) has the details; for someone outside your
team, [share a link](pages.md) instead.

## Share a session

Your sessions are private: on a control plane with several people, nobody else sees them, not even their names. To let a
teammate follow one, share it.

**From the dashboard:** open the session's page and press **Share**. Choose a person or a team, **Read** or **Chat**,
whether their agents may read it too (Read only), how long under **For** (An hour, A day, A week or No end), and say why
if you like. The page lists whom it's shared with, each with **Stop sharing**. The button shows only on sessions you
may share, and the control plane decides and records each share as yours.

**From the command line:**

```sh
fleetlayer session share review --with dana --why "so Dana can follow the migration"
fleetlayer session share review --with team:qa --for 7d --why "the QA team watches this release"
```

- **Read** (the default): it shows in their fleet (the phone, the dashboard, `fleetlayer fleet`), and they can read its
  transcript, summaries and status. Nothing else of yours appears. When they can't see the machine it runs on, it
  shows under **Shared with you** (last in the apps' list grouped by machine or node, and on the dashboard's overview),
  with your name as the one who shared it; of the machine they see only its name.
- **Chat**: they can also say things in it and answer its prompts. **Answering a permission prompt approves what your
  agent asked to do**, so give chat to someone you'd trust with that. Only you can give it, from the dashboard or the
  Fleetlayer app, and it asks for your passkey first (once in ten minutes, like changing people, and in the same
  browser or device; a passkey that's held, one a recovery invite added, counts only once the operator has approved
  it on the sign-in machine): an agent asked to (`fleetlayer session share --chat`) is refused. What they say starts
  with a line naming them, and every answer is in the audit log with the share that allowed it.
- **A team** (`--with team:<name>`) means its members as they change: someone who joins later sees it, someone who
  leaves doesn't.
- **Their agents** (`--agents`, read only): their own agents may read it too, to catch up on your work. A chat share
  never reaches agents.
- **It stays with that session**, by its ID: renaming or resuming it keeps the share, and a new session in the same tab
  starts private again. It never lets them start, close, interrupt or type commands in it, or share it on.
- `fleetlayer session shares` lists what you've shared, `fleetlayer session unshare review --with dana` stops one
  (or **Stop sharing** on the session's page in the dashboard). A
  share also ends when its time runs out or as soon as you may no longer share the session (or, for chat, answer in
  it yourself); a `deny` rule about them always wins.

An agent asked to share a session can make read shares; Fleetlayer's default approvals ask you first.
[Session shares](../access-control.md#session-shares-one-session-opened-to-a-person-or-a-team) has the details.

## Tag a teammate

In a page's chat, start a message with `@handle` to send it to that person instead of the agent: `@nathan can you check
this line?`. It stays in the page's chat, and the agent never sees it (its history shows that there was a message
between people, not what it said). Only someone who may read the page can be tagged; for anyone else the chat offers
**Share it with …**. A mention further into a message (`ask @nathan before merging`) goes to the agent as usual, and
tells Nathan too. An agent can tag its person in a reply when it needs them.

## Tell people by Slack and email

To have people told by a Slack direct message when they're tagged or a page is shared with them, set up the [Slack
plugin](../plugins/slack.md) and add, on its node:

```yaml
plugins:
  - name: slack
    command: fleetlayer-slack
    grants: [event.subscribe, event.subscribe.people, event.publish]
    config:
      tell_people: true
      # … the rest of its config
```

and a rule naming it in the policy, since these carry people's addresses and nothing else may hear them:

```yaml
allow:
  - who: plugin:slack@team-server
    can: subscribe
    to: channel:people
```

The bot finds each person by their Slack user in `people:`, or by the email address they signed in with (the app
needs the scopes `im:write` and `users:read.email`). Each delivery shows in `fleetlayer events --channel notices`,
so a notice nobody received doesn't go unnoticed.

To email them as well, set up the [mail plugin](../plugins/mail.md#shares-and-mentions) with `tell_people: true` (and
`settings_url`, your dashboard's Access page under People), the grant `event.subscribe.people`, and a rule naming it for
`channel:people` and `channel:notices`. The email says only who shared or mentioned them and the link: nothing from the
page or session.

**Each person chooses.** Under **Notifications** on the dashboard's Access page (under People), each person ticks Slack, email or both
for shares and for mentions, or neither. Until they choose, they're told once: by Slack where the bot reaches them,
else by email a minute later. Phone notifications come later.

## What each person sees

- Each person reads their own pages and their teams' pages, and the pages shared with them, under **Shared with you**.
- Each person sees their own sessions and the sessions shared with them (or their teams), and no one else's.
- Someone who may read a page but not ask its agent sees, in its chat, only what they wrote and what was addressed to
  them.
- Every share, every mention and every message typed into a session is in the control plane's audit log, with who did
  it.
