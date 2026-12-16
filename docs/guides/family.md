# Your family on your fleet

Someone in your family wants agents of their own: an assistant, or an app they want to build. You run the fleet; they
have a phone and no interest in terminals. This guide is the evening it takes: what you run, in order, and what they
see on their phone at each step. [People at home](household-and-company.md) covers the same ground in less detail and
next to a company.

**Not yet run end to end with a second person.** The invite, the passkey, the app's sign-in and the access rules were
checked in a dry run on a throwaway fleet, played from both sides by one person, with no real second phone. These
steps haven't yet been run end to end with someone else: confirming their machine at the sign-in service
([below](#confirm-their-machine-is-theirs)), recording their phone at `/account/devices/add` and seeing their own
sessions' summaries and names on it, and a shared project with both of you in it (step 5).

What they get:

- **Their own agents, private.** Agents on a machine of theirs are theirs alone. You don't see that machine or its
  sessions, admin or not, and can't type into them. They can't see yours either.
- **A shared project**, if you're building something together: sessions on a machine your team owns, where you both
  chat and the agent knows who said what.
- **The Fleetlayer app**, signed in with a passkey: their agents, their questions and approvals.

Before you start, you need a fleet with the [sign-in service](sign-in.md) running, at an address on a domain you'll
keep (passkeys belong to it).

## 1. Get the sign-in service ready for them

One setting in the sign-in service's config makes their first minutes work without you:

```yaml
fleet: https://fleet.example.com        # your control plane's public address
```

- **`fleet:`**: the page they land on after making their passkey tells them to install the app and shows this
  address, with an **Open in the Fleetlayer app** button and a QR code. Without it, the page tells them to ask you
  for the address.
- **The app** signs in through the service's built-in `mobile` client. Everyone may use it by default; nothing else
  needs a rule.

In `control.yaml`, `signin:` set to the sign-in service's address makes `invite add` print the link to send.

Give your place a name, or their invite says "You're invited" with no name:

```sh
fleetlayer admin tenant rename home home --name "Broadbent home"
```

Give every machine you already have an owner (`fleetlayer admin node list` shows them): yours with
`node owner <machine> <you>`, shared ones (the sign-in service, the hub) with `node owner <machine> tenant`. A machine
nobody owns is the admins' alone once a second person joins, so nothing of yours is left in between. Do the same for
your pages and app spaces in the policy's `owners:` (`"page:personal/*": person:<you>`): a space not named after
someone's handle is nobody's, which only admins' agents reach.

## 2. A machine for their agents

Their agents run on a node of their own: a computer of theirs, a small VM, or their own Unix user on a computer you
already have. Enrol it as you would any machine ([Server setup](server-setup.md)). On a shared computer, give them
their own Unix user, with its own node and token, so their agents' files and secrets are out of reach of yours.

Install and sign in the agent's harness for that user too. A new Unix user's login shell must find `claude`; if it
doesn't, every session exits as soon as it starts.

## 3. Invite them

```sh
fleetlayer admin --tenant home invite add --handle sam --role member --node sams-machine
```

- It prints the link to send them. The link works once, for 7 days, and isn't shown again.
- `--node` hands that machine to them when they accept. Until then it's yours. A machine you enrol later is handed
  over with `fleetlayer admin --tenant home node owner <machine> sam`.
- `--team <name>` puts them in a team at once (step 5).

**What they see:**

1. **The invite**: their place's name, one field ("Your name") and **Make my passkey**. Their phone asks for Face ID
   or their fingerprint, and saves the passkey in its password manager.
2. **Signed in**: the next step, in one box: install the Fleetlayer app (App Store), open it on your fleet (the
   button, or the address to type), and sign in with the passkey they just made.
3. **The app**: the address filled in. They tap **Sign in**, then **Add this device?** on the sign-in service's page, and use their passkey again.
   The app opens on their sessions.

On an iPhone with iOS 26, the app tells them when an agent needs them. The Android app doesn't send notifications yet, so on Android their agents' questions wait in the app until they open it.

### Confirm their machine is theirs

Once they've accepted (so the control plane names them as its owner: `fleetlayer admin --tenant home node list`
shows it), confirm each of their machines at the sign-in service. That's where machines learn whose machine is whose,
never from the control plane:

1. On their machine, as their Unix user: `fleetlayer identity enrol`. It prints a link to the sign-in service's
   `/workload/confirm`. A machine set up only to run agents may not know your sign-in service yet, and enrol then
   says so: add `identity: {issuer: https://<your sign-in service>}` to its `node.yaml`, restart the node and run it
   again.
2. You open it (an admin confirms), check the machine's name, its key's fingerprint and its owner (their handle), and
   confirm with your passkey within ten minutes. The owner recorded is the one shown, never the admin who confirms.
3. On their machine again: `fleetlayer identity status` shows them as its owner.
4. On their phone: they record it as theirs at the sign-in service's **/account/devices/add** (below), so it reads
   their machines' summaries and session names.

From then on, with machines of two people confirmed, each machine encrypts its summaries and session names only to
machines with the same owner, and their sessions' transcripts are shown only to their own machines and devices. Both
start by themselves ([Households and companies](household-and-company.md)).

Their phone reads their machines' summaries once they've recorded it as theirs at the sign-in service: the app opens
its **/account/devices/add** page by itself once the phone can approve things (later: Settings, **Approve from this
phone**), and they confirm with their passkey. `/account/devices` lists their devices; you can remove a lost one there,
never add one. Once it's recorded, their phone shows their own sessions' summaries and names
([Summaries](../plugins/summaries.md)).

A machine confirmed before owners were recorded has none: record it on the sign-in service's `/workload/owners`, which
lists such machines beside the owner the control plane names and records the ones you tick with one passkey step, or
run `fleetlayer identity enrol` on it and confirm it again. One confirmed while it was still yours records you: run
`fleetlayer identity enrol` on it again after the handover and confirm it.

## 4. Their first agent

Start a session on their machine for them, or let them tap **New session** in the app. It picks one of their own
machines, never a shared one: a team's machine is theirs to choose, marked as shared with the team named, since
everyone in it reads what happens there.
Its sessions are theirs: you can start one there only before you hand the machine over.

If their agent needs a sign-in of theirs (their email, a calendar), the secret goes from their phone, or from any
browser where they sign with their passkey, to their machine encrypted end to end, never through the chat
([Credentials](../credentials.md)).

## 5. A project you build together

Put the project on a machine your team owns. Every member of the team can read its sessions, chat in them and start
new ones there; answering their prompts, interrupting and closing still take a rule
([Working with your team](working-with-your-team.md)).

```sh
fleetlayer admin --tenant home team add family-app
fleetlayer admin --tenant home team member family-app sam
fleetlayer admin --tenant home team member family-app you
fleetlayer admin --tenant home node owner app-builds team:family-app
```

Every message in a shared session starts with who sent it (`From Sam (the Fleetlayer app): …`), so the agent knows
who asked, and the agent can address each of you by name.

**Three sessions, not one.** One session asking both of you everything gets noisy: they get your hosting questions,
you get their colour choices. Split it:

| Session | Where | Who's in it |
|---|---|---|
| `app` | the team's machine | both of you: the project itself |
| `app-sam` | Sam's machine | Sam: product and design questions, in plain words |
| `app-tech` | your machine | you: hosting, accounts, money, keys and other technical questions |

The `app` session hands each question to the session it belongs to with `fleetlayer msg send` (a team's agents may
message its members' sessions), carries on meanwhile, and applies the answer when it comes. Each of you mutes what you
don't want pinged about and can still read it:

```sh
fleetlayer notify --session app-tech@your-machine --mute
```

Or swipe the session left in the app and tap **Mute**. To let Sam read the technical session without being able to
type into it, share it read-only from the dashboard (**Share** → **Read**).

Tell the agent who it's working with: who leads the product and the design, who decides on technical matters, money
and anything public, and how each of you likes to be asked. Put it in the project's `AGENTS.md`.

## 6. When something says no

Sam may tap something the policy doesn't allow. The app tells them in plain words: "You can't chat in assistant on
your-machine. If you need it, ask one of your fleet's admins." You see why, with the rule, in the audit log or with:

```sh
fleetlayer admin --tenant home acl explain --from person:sam --can attach --to assistant@your-machine
```

Approval requests about Sam's things go to Sam, not to you
([who decides a request](../access-control.md#who-decides-a-request)).

## If something goes wrong

- **"No access" in the app after their passkey**: the policy refuses them the app. A `deny` rule on `service:mobile`,
  or `default_people: deny`, does that.
- **Their machine isn't in New Session**: check its harness is installed for their user and the node has linked since.
- **Your laptop reads their summaries, or `fleetlayer identity status` names nobody as owner**: their machine was
  confirmed before it was theirs. Run `fleetlayer identity enrol` on it again and confirm it.
- **Their invite expired or was used**: `invite revoke sam`, then `invite add` again.
- **A lost phone**: `fleetlayer admin --tenant home invite add --handle sam --person <their person ID>` gets the same
  person back in with a new passkey.
