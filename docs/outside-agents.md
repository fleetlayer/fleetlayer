# Outside agents

An outside agent is an agent that runs on none of your plane's machines. It's an assistant in another company's app,
such as the agent a family member chats with in a messaging app. It belongs to one of your people, has an address like
your own agents (`kiwi@muse`), and signs in with a key of its own. It reaches nothing until a rule names it, and every
message it sends arrives as outside data.

The door outside agents connect through comes next (sc-12801), as do answers sent back to them (sc-12802). This page
covers the agent itself: adding it, its key, its name and what the policy lets it do.

## Add one

```sh
fleetlayer admin outside-agent add kiwi@muse --owner person:masha --title "Kiwi, Masha's Muse agent"
```

The command prints the key once. Paste it into the other app's secret field, and don't keep a copy anywhere else.
The plane keeps only the key's hash, so it can't show the key again. If you lose the key, replace it.

- **The address** is `<name>@<label>`. You choose the label. It can be anything that would do as a machine's name
  (`muse`, `meta-muse`, `external`) and means nothing in itself. Several outside agents can share a label.
- **The owner** is the person the agent acts for, one of the tenant's members.
- **The title** is what the agent's messages say it is. Only this record sets it, so nothing the agent sends can
  change who it says it is. Without `--title`, it's "<name>, <person>'s outside agent".

```sh
fleetlayer admin outside-agent list             # every outside agent, its person and title, never a key
fleetlayer admin outside-agent rotate kiwi@muse  # a new key, printed once; the old one stops working at once
fleetlayer admin outside-agent remove kiwi@muse  # its key stops working at once
```

Each change goes in the audit log.

## Its label is a name like a machine's

The part after the `@` names one thing only: a machine, a connected fleet or outside agents. The plane refuses a label
that:

- is a machine's name, compared without case (`kiwi@Studio` when you have a machine called `studio`);
- is a name one of your machines had before it was removed, so a rule written for the old machine never covers an
  outside agent;
- is a connected fleet's name;
- is already named as a machine by your access policy, a subscription, a watch, a share or an approval. Anything
  written for that machine would start covering the new agent, so change those first or pick another label.

It works the other way too: no machine, and no connected fleet, can later take a label your outside agents use. The label stays taken after you remove its last agent, because rules and approvals may still name it. Another outside agent can use it again.

Labels are compared after Unicode normalisation (NFKC) and without case, so `ｍｕｓｅ` and `Muse` are both `muse`.

## What the policy lets it do

An outside agent isn't one of the person's agents. It isn't a member of the tenant, so it counts as `outside`, and
it gets only what a rule names it for:

```yaml
allow:
  - { who: kiwi@muse, can: message, to: finances@laptop }
```

A rule takes it in when it names the agent: its address (`kiwi@muse`), any agent with its label (`*@muse`), or the
class term `outside-agent`, which means every outside agent. Rules compare outside agents' addresses without case.
None of these take it in:

- `*`, `*@*`, or a pattern with a wildcard after the `@` (`kiwi@*`, `kiwi@mu*`);
- `owned-by:person:masha` and `owner`, so it doesn't get what its person's agents get;
- teams, roles, groups and `outside`;
- the built-in `default: allow`, which lets an agent reach what its owner reaches.

Writing to an outside agent takes a rule that names it as the target, in the same ways. A rule with no `to` never
covers one.

Leaving an outside agent out of those terms only ever narrows what it gets. Rules that refuse still bind it through
every pattern: `deny: [{ who: "*@*", can: message }]` refuses Kiwi, as do `owned-by:person:masha` and `outside` in a
`deny` or `only` rule. Limits and `ask:` rules apply as written. An outside agent also counts as reading untrusted input
whatever `untrusted:` says, so it can never put a secret on a node or make, pause or destroy a machine.

## Its messages

A message from an outside agent always arrives as outside data. It's labelled with the title from its record
("Message from Kiwi, Masha's Muse agent via Fleetlayer"), and its text is framed with both of Fleetlayer's warnings:
that it carries outside data, and that its sender reads untrusted input.

A message holds up to 16 KiB.

## Its key

An outside agent's key looks like `flk_out_<id>_<secret>`. The ID finds it, the secret is 256 random bits, and the
last six characters are a checksum. The checksum lets secret scanners (GitHub's push protection, Betterleaks) tell a
real key from text that looks like one, and the plane checks it before looking anything up. The plane keeps the key's
SHA-256 and compares it in constant time.

The key opens nothing but the door outside agents connect through. The API (`/v1`), a node's link and the hooks
listener all refuse it up front with "an outside agent's key works only where outside agents connect, never here".
