# Notifications and session icons

Each person's notification settings live on the control plane, so their phone, the dashboard and any other app of theirs
follow one set: which events notify them, on which of their devices, and which sessions they muted. Sessions' icons
are on the control plane too, set by rule, so a project's sessions look the same everywhere. Agents can set both within the
rules below: an agent setting up a project for a family or a team does the whole setup itself instead of asking each
person to tap through their settings.

## What a person can choose

- **Events:** `needs-you` (a session waiting for them: a permission, a plan to read, its start-up screen), `question`
  (a session asking them something, whether it stopped to ask or asked with `fleetlayer ask` and carried on), `done` (a session finished its turn) and `message` (every message). By default
  `needs-you` and `question`.
- **Devices:** `phone`, `web`, `desktop`, `slack`, `email`. By default all of them.
- **Per session:** its own events and devices (overriding the defaults), and a mute: nothing from a muted session
  notifies.
- **Whether agents may set them** for sessions shared with them (`agentsMay`, on unless they turn it off).

There are no quiet hours: the phone's own focus modes (Sleep, Do Not Disturb) keep nights quiet, and Fleetlayer always
sends, so the notifications are waiting in the morning.

Today the control plane's phone pushes follow `needs-you` and `question`; the apps that notify of `done` and `message` read
the same settings and apply them themselves. Each session in a device's `GET /v1/fleet` carries `notify`: what reaches
that person from it, all settings applied (`{events, devices, muted, byAgent}`).

## Who may change them

| Who | What |
| --- | --- |
| The person (from a device of theirs, or the dashboard with a delegate token naming them) | Everything of theirs: `GET`/`PUT /v1/me/notify` ([Protocol](protocol.md)) |
| An agent, for its node's owner | Their defaults, and any session both of them may read |
| An agent, for someone else | Only a session the agent started, or one on the agent's own node that was shared with that person, and only while they let agents. Never their defaults |

Every change an agent makes is in the [audit log](access-control.md#the-audit-log) (verb `notify`, the person and the
session as its target), and the person can always change it back. When a person mutes or unmutes a session themselves,
the mute is theirs from then on. Who set each part (what notifies, where, the mute) is kept per part, so changing one
part never makes an agent's choice of another the person's, and a reset never turns `agentsMay` back on.

**A permission prompt can't be hidden by someone else.** When an agent muted a session for a person, or left
`needs-you` out of what notifies them, a permission prompt that person may answer still reaches their phone. Only the
person can silence those, by muting the session themselves.

## From an agent

```sh
fleetlayer notify                                    # your person's defaults
fleetlayer notify --events needs-you,question,done   # change them
fleetlayer notify --for ana --session project@laptop --mute
fleetlayer notify --for ana --session ana-questions --events needs-you,question --devices phone
fleetlayer notify --session build --reset            # back to the defaults
```

With no change, it shows the settings. `--why` (or `FLEETLAYER_WHY`) goes into the audit entry. On the link this is
`link/notify` ([Link](link.md)).

A family's project, for example: one shared session does the work and each person has a session of their own for their
questions. The agent that sets it up starts the three sessions, shares the project session with both people, mutes the
project session for each, and leaves each person's own session notifying them of `needs-you` and `question`. Each
person is then pinged only when their own session needs them.

## Session icons

A session's icon is the most specific rule that matches it:

1. `session:<tab or ID>[@<node>]`: one session;
2. `folder:<path>[@<node>]`: every session in that folder on that node (the deepest folder wins);
3. `project:<name>[@<node>]`: every session of the project on that node (the `projects:` of its node.yaml, or one
   picked in the session). Project names are each node's own, so a project on two machines takes a rule on each.

An icon is one of `--icon <name>` (from the icon set the apps share), `--text <one or two characters>`, `--site
<host>` (the site's own icon) or `--picture <https address>` (a logo), with `--colour #rrggbb` if wanted.

**The control plane fetches pictures, never the viewers.** When a rule names a picture or a site, the control plane fetches it
once, as the rule is set, and the rule then names the control plane's copy (`picture: /v1/icons/<hash>`). An agent that sets
a picture so learns nothing about who opens the fleet or when, and can't show each viewer a different one. The fetch
is https only, from a host name (never an IP address, never credentials), and is refused when the host resolves to a
private, loopback or link-local address, checked again on every redirect (5 at most). It reads 1 MiB at most, takes
PNG, JPEG, GIF, WebP, ICO or BMP up to 2048 pixels a side (not SVG), and keeps a fresh PNG of 256 pixels at most,
with none of the source's metadata. The control plane fetches three at once at most, and gives one rule 20 seconds. A fetch
that fails says only that it failed (or what the site answered), never why the control plane's network refused it. A site's icon is found the way the phone app finds one ([its guide](guides/phone-app.md)): the front page's
icon links, PNG and the largest first, then the usual paths. A fetch that fails refuses the rule and says why; to
pick up a changed logo, set the rule again. The address it came from is kept in the audit log and shown to the agent
that set it (`fleetlayer icon list`), never in the fleet.

```sh
fleetlayer icon set --project Garden --icon plant --colour '#2f9e44'
fleetlayer icon set --project Garden --picture https://garden.example/logo.png   # once it has a logo
fleetlayer icon set --folder ~/code/site --site example.com
fleetlayer icon clear --folder ~/code/site
fleetlayer icon list
```

A new project usually starts with a library icon; once it has a logo, its agent moves the project's rule to the logo
and every session of the project follows. Each session in `GET /v1/fleet` carries its `icon`; a `picture` there is a path on the control plane, loaded with the same
token (`GET /v1/icons/<hash>`, only for someone whose fleet shows it, and cacheable for good); a person's own icon for a
session (their view, `GET /v1/me/view`) still wins on their devices.

Who may set one: a session for itself and any session on its own node, and for folders and projects on its own node (a
project once one of its sessions there is under it). A rule for another node needs `close` on the sessions it covers.
`fleetlayer icon list` shows only the rules the caller could see. Every change is audited (verb `icon`); a node's
sessions take 200 rules at most.
