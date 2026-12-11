# A household and a company on one fleet

One person often has two lives for their agents: home (the family's photos, the household's bills) and work (the
company's repositories, its servers). Fleetlayer keeps both on one fleet without mixing them. You sign in once, with
one passkey, and each side is its own **tenant**: its own members, its own access policy, its own audit log. Agents
belong to whichever tenants admit them, and one that works for both (a finances agent, say) is admitted to both, and
judged in each by that tenant's own rules.

This guide sets up a household tenant and a company tenant beside it. The model behind it is on
[Sign-in](../sso.md); the commands are run where the control plane's database is (`--db`, or inside its container).

## What stays apart

- **You're one person** everywhere, with one account and your passkeys. In each tenant you have a handle and a role:
  admin at home, say, and member at work.
- **Data never crosses tenants.** Each tenant has its own policy, teams, owners and audit log. A tenant's admins
  see nothing of your other tenants, not even that they exist.
- **Machines belong to someone.** Your laptop is yours: its agents can work for any tenant that admits them. A
  company build server belongs to the company tenant, and stays when the person who set it up leaves.
- **Every access is decided in the tenant that owns what it touches**, by that tenant's policy, and recorded in its
  log. When two agents talk (a message, a shared tool), every tenant either belongs to must allow it.
- **Your agents' requests come to you.** At home, a request about your laptop or your agents goes to your phone, not to
  every admin's; a shared node's go to its team. An admin decides only what's the household's own, or what a rule
  sends to the admins ([who decides a request](../access-control.md#who-decides-a-request)).

## 1. Name the first tenant

A fleet starts with one tenant, `default`. Name it for the household:

```sh
fleetlayer admin tenant rename default home --name "Home"
```

Renaming changes its slug and name, never its ID: every audit entry is chained with the tenant's ID in it, so a new
ID would break the chain. Rename by slug, as here, and the log still verifies.

## 2. People at home

The person setting this up does the technical part. The person they invite only opens a link, makes a passkey and
signs in to the phone app: nothing on this page is theirs to do.

**Give every machine an owner first** (`fleetlayer admin --tenant home node list`): yours with `node owner
<machine> <you>`, shared ones with `node owner <machine> tenant`. Once a second person joins, a machine nobody owns is
the admins' alone, and so is a pages or app space not named after someone's handle: give yours to you in the policy's
`owners:` (`"page:personal/*": person:sam`).

Everyone you invite may use the phone app from the start: the sign-in service has the app's client built in
([Sign-in](../plugins/signin.md#an-app-on-a-persons-own-device)). Set its `fleet:` to your control plane's public
address, so the page they land on after their passkey tells them to get the app and what to type in it.

**Invite each person.** With `signin:` set in `control.yaml`, the command prints the link to send; it works once, for
7 days (before a sign-in service is set up, it's a code for `invite redeem`):

```sh
fleetlayer admin --tenant home invite add --handle sam --role admin
fleetlayer admin --tenant home invite add --handle alex --role member --team family-app --node alex-laptop
```

They open the link on their phone, type their name and make a passkey. The page then tells them to install the
Fleetlayer app and open it on your fleet (a button, a QR code, or the address to type), and sign in with the same passkey.
Through Fleetlayer's relay, the page points to the dashboard and to Tailscale instead, until the apps can check the
control plane's key.

**Their machines become theirs when they join:** each `--node` the invite names. Until then, every machine you
enrolled is yours, theirs included. A machine you enrol later is given to them with
`fleetlayer admin --tenant home node owner <machine> <handle>` (only once they've joined).

**A machine changes hands with nothing else.** Its owner moves; what its earlier sessions left in its home (their
transcripts, sign-ins to Claude, Codex and GitHub, secrets, files) stays, its token stays the same, and those sessions
now count as the new owner's. Both commands say so when the machine has a previous owner or sessions recorded. Before
handing over a machine you've used, clean up that home (or give them a Unix user of their own) and rotate its token
with `fleetlayer admin --tenant home node rotate-token <machine>`. And invite yourself first: until an admin has
signed up, whoever redeems the first admin invite owns every machine without an owner, which `invite add` warns about.

**Their summaries are theirs** once summaries are encrypted end to end
([summaries](../plugins/summaries.md#sealed-summaries)). Confirm each machine's key at the sign-in service after its
owner is set (`fleetlayer identity enrol` on it, then `/workload/confirm`): that's where nodes learn whose machine it
is, never from the control plane. A machine confirmed from now on records its owner then; one confirmed before owners
were recorded needs confirming again. Confirm every machine's owner before their machines join. Once the sign-in service
shows machines of two people (or a person and a team), each machine encrypts its summaries and session names only to
machines with the same owner, by itself. Give your own machines, a home server you use included, to you rather than
leaving them nobody's: a machine nobody owns is the admins', another owner than yours, so once it starts it encrypts
only to other machines nobody owns (and the admins' phones), and your laptop stops reading its summaries. Give it an
owner, you or a team, rather than turning the rule off. Your phone keeps reading your machines' summaries and session
names. Theirs reads their own once they record it at the sign-in service (the app opens `/account/devices/add` for them
once it can approve); until then their phone shows their summaries as encrypted and their sessions by their IDs.

**Their transcripts are theirs** too, once same-owner encryption is on, which happens by itself as above. A machine
owned by a person shows its sessions' transcripts, and transcript searches over them, only to that person's own machines
and to her through the app and the dashboard. As an admin, you don't read a member's transcripts, not even from the
dashboard, though you can still change the policy: privacy between people is by who owns the machine. A dashboard's
token can name any person, so keep the dashboard on a machine only you run. The control plane checks its policy as well,
but on its own the machine takes the control plane's word for who is asking, and transcripts cross it unencrypted. Add
`transcripts: {sealed: true}` to a machine's node.yaml to encrypt each page and search hit to the one reader that asked:
her own machines, or her devices recorded at the sign-in service. The control plane then carries only ciphertext. Turn
it on once her phone is a reader (Settings, Approve from this phone, Read sealed sessions here): until then the app
shows that machine's conversations as encrypted to her devices. The dashboard shows them as encrypted too, unless its
own node has the same owner as the machine and the policy names its plugin in `act_for_people` ([encrypted
transcripts](../envelopes.md#sealed-transcripts)).

What she types into her sessions from the dashboard or a page's chat can be encrypted end to end as well: give the
plugin the `say.seal` grant and name it in `act_for_people`, and its own node encrypts each message to the session's
machine ([people's messages](../envelopes.md#peoples-messages)). Today's phone apps don't encrypt her messages yet
(the next release does), so leave `says: {sealed: true}` off her machines until hers does, or what she sends from her
phone is refused.

A machine of theirs can also be their own Unix user on a shared computer: its own node, with its own token, and the
agent's harness installed and signed in for that user (a new user's login shell must find `claude`). Its sessions are
theirs alone: you see neither the machine nor its sessions, admin or not, and can't type into them.

**A project you share** goes on a machine your team owns. The team's members chat in its sessions and start new ones
there by default:

```sh
fleetlayer admin --tenant home team add family-app
fleetlayer admin --tenant home team member family-app sam
fleetlayer admin --tenant home node owner app-builds team:family-app
```

Each message in that session starts with who sent it (`From Alex (the Fleetlayer app): …`), so the agent knows who
asked. To reach your own laptop's agents, give your devices owners, so their agents count as yours:

```sh
fleetlayer admin --tenant home node owner laptop sam
fleetlayer admin --tenant home agent admit "*@laptop"
```

## 3. The company beside it

Make the company's tenant, and invite its people. You already have an account, so your invite names your person ID
(`fleetlayer admin person list` shows it) and adds the tenant to the account you have:

```sh
fleetlayer admin tenant add acme --name "Acme"
fleetlayer admin --tenant acme team add engineering
fleetlayer admin --tenant acme invite add --handle sbrown --role admin --person <your person ID>
fleetlayer admin --tenant acme invite add --handle david --role member --team engineering
```

The company's own machines belong to the company, or to one of its teams:

```sh
fleetlayer admin --tenant acme node add build-vm --owner team:engineering
```

Which of your laptop's agents work for the company is the company's choice: it admits them by name, not every agent on
your laptop.

```sh
fleetlayer admin --tenant acme agent admit "work@laptop"
fleetlayer admin --tenant acme agent admit "work-*@laptop"
```

## 4. An agent that works for both

A finances agent might file the household's receipts and also draft the company's expense reports. Admit it to both:

```sh
fleetlayer admin --tenant home agent admit "finances@laptop"
fleetlayer admin --tenant acme agent admit "finances@laptop"
```

Each tenant then decides what it may do there, with its own policy. Each sees that the agent is also a member somewhere
else (a count, never where), and can refuse that. An agent of yours counts as a member only while you are: if you
leave the company, your agents lose the company tenant and keep working at home.

## 5. A policy for each

Give each tenant its policy, kept in git ([Access control](../access-control.md)). With the control plane in a
container, mount a folder with one file per tenant, named by slug, and point `FLEETLAYER_CONTROL_POLICY_FILE` at it
([The control plane in a container](control-plane-container.md)):

```text
policies/
  home.yaml
  acme.yaml
```

A tenant with no policy of its own decides people with the built-in defaults (each person reads their own things).

## Signing in

You sign in once. A service knows which tenant a request is for (by its address, or how it's registered), and when you
belong to several, the sign-in page asks which; switching is a new sign-in for the other tenant. A session or token is
always for one tenant at a time, so nothing you do at work is decided by your home policy, or the other way round.

## Footguns

- **Rename a tenant by its slug, never its ID**, as above: the ID is part of every audit entry's hash.
- **Commands don't write the audit log themselves.** A command that changes members, teams or owners queues its
  audit entries, and the running control plane adds them to the log: the command doesn't hold the audit key, and
  two writers would race for the log's next entry. They appear once the control plane has picked them up.
- **History stays where it was written.** Adding the company tenant doesn't move anything that happened before into
  it, since moving rows between tenants would break the audit log's tree.
- **An agent no tenant admitted can do nothing**, and says so: `agent admit` lets it in.
