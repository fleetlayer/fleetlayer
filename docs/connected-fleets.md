# Connected fleets

Two Fleetlayer control planes can join, so that their agents can message each other across them: your own fleet and
your company's, or two companies working together. Each side stays in charge of its own fleet. A connected
fleet is called a peer here.

Joining needs [control plane identity](plane-identity.md) on both sides: each control plane proves who it is with its own key, held by
its signer, never by the control plane.

Joining by itself lets nothing through: a message crosses only between two agents both admins paired, each on their
own side ([Messages across](#messages-across)).

## Set it up

Each control plane needs a signer (`plane_signer` in `control.yaml`, see [Control plane identity](plane-identity.md)). **Only the
inviting control plane needs an address** other control planes can dial, in `control.yaml`; the joining control plane always dials out and can
stay completely private (no address, no open port, no tunnel):

```yaml
peer_address: wss://fleet.example.com/v1/peer
```

`/v1/peer` is on the control plane's API port. Expose it through the same proxy as the rest of the API, over TLS.
Joining needs no token: the invite and the control plane keys are the proof. The joining control plane sends the invite's secret in
its first message, so TLS must run from the joining control plane to your proxy and on to the control plane over a network you
trust: anyone who can read that traffic could use the invite up first (they still couldn't join, since the codes
wouldn't match, but the invite would be gone).

Joining dials only public addresses. For two control planes on one network (a home lab, tests), allow loopback and private
addresses with `peer_private_addresses: true`.

## Join two control planes

1. **On the inviting control plane**, make an invite, naming the other control plane as you'll call it:

   ```sh
   fleetlayer admin peer invite acme
   ```

   It prints an invite (`fli_…`), good once, for an hour (`--hours` up to 168). Give it to the other control plane's admin
   privately. Only a hash of its secret is kept.

2. **On the joining control plane**, join with it, naming the inviting control plane as you'll call it:

   ```sh
   fleetlayer admin peer join fli_… home
   ```

   The two control planes check each other's cards and keys, each pins the other's key history, and each control plane's
   signer records the join as pending.

3. **Each admin types the other's code, on their own control plane's signer.** The codes come from the signer, never from the
   control plane, and only the signer's own Unix user can confirm, so a control plane someone has taken over can't
   join a control plane by itself. On each side, as the signer's user:

   ```sh
   fleetlayer-plane-signer peers
   # fp_…  pending (58 min left)  your code: river cabin lunar wheat
   ```

   Check that the control plane ID beside the code is the one the other admin gives you. Read your code to them over a call
   or a chat you trust, and type theirs:

   ```sh
   fleetlayer-plane-signer confirm fp_… maple orbit stone tiger
   ```

   The right code confirms the control plane on that signer, and the control plane makes the peer active within ten seconds.
   Typing your own code is refused and changes nothing. Any other code ends the join on that side, and the inviting
   side makes a new invite. A join nobody confirms within the hour is dropped, on the signer and the control plane.

The codes catch a join where someone in between swapped a key: the two screens would then show codes that don't
match. Each code comes from both control plane IDs as well as the join, so a control plane someone has taken over can't reuse
an honest join to confirm a control plane of its own: its code would differ. Whoever moves second can't steer the codes, because the joining control plane commits to its values before it sees the
inviting control plane's.

## Manage peers

```sh
fleetlayer admin peer list             # name, state, plane ID, and each guest join's read-back code
fleetlayer admin peer suspend acme --reason "investigating"
fleetlayer admin peer resume acme
fleetlayer admin peer remove acme      # forgets its keys; its row stays in the list with --all
```

After `peer remove`, run `fleetlayer-plane-signer forget <plane>` on the signer too, so it stops signing link proofs
for that control plane.

A peer belongs to the tenant it joined (`--tenant`), and a control plane can be a peer of only one tenant here. Every change
goes into the audit log, and the control plane publishes `peer.changed` on the `access` channel for each one,
including those made with `fleetlayer admin`.

## What a peer record holds

| Field | What it holds |
|---|---|
| name | what this control plane calls the peer |
| control plane ID | the peer's ID, which comes from its keys and never changes |
| tenant | the tenant here the peer belongs to |
| state | `pending`, `active`, `suspended` or `removed` |
| role | whether this control plane invited or joined |
| history | the peer's key history as pinned at the join; a later card must extend it |
| card | its last public card |
| transcript | what the join said, hashed; both codes come from it |
| address | where to dial it, when it gave one |
| confirmed by | the control plane signer, and when it confirmed |
| suspension | why, when it's suspended |

A peer's name, and anything its card says, are labels for people. They never become grants, policy names or
identities on your control plane.

## How a join works

The joining control plane dials the inviting control plane's `peer_address` and they exchange two JSON-RPC requests over a WebSocket.
The nonces and proofs come from each control plane's signer, never from the control planes, which only carry them:

1. `peer/join_commit {protocol, secret, commit}`: the invite's secret, which the inviting control plane checks against the
   hash it kept and uses up, and the joining signer's commitment to a nonce it made, its control plane's card, the secret's
   hash and the inviting control plane's ID. The inviting signer keeps the secret's hash and makes its own nonce only now, once
   it holds the commitment, and the answer is that nonce and its card.
2. `peer/join_reveal {nonce, card, proof, address}`: the joining signer opens its commitment and proves, with its
   signature over the transcript naming the inviting control plane. The inviting signer checks the opening, the card and the
   proof itself, and answers with its own proof.

The transcript hashes the invite's secret, both cards, the commitment and both nonces. Each code is four words of the
BIP 39 English list from the side's role, both control plane IDs and the transcript. Because each signer makes its own nonce,
and the joining one commits before it sees the other's, no one (not even a control plane someone has taken over) can
search for values that make the codes come out as they like: every input of the transcript is fixed by a signer before
the other side's nonce is revealed, so each join is one guess in 2^44. A signer answers at most 2 joins an hour, and
counts answered joins that were never finished (`fleetlayer-plane-signer peers` shows the total; each is in its log).

Each signer keeps its own list of joined control planes, which a control plane can't edit: pending until a person confirms
one there, then confirmed. A join that ended (a wrong code, or nobody confirmed it within the hour) keeps its control plane
out for a day, or until `fleetlayer-plane-signer forget`, and a control plane on the list can't start another join. Starting a
join counts toward a limit of 5 an hour. The signer signs link proofs only for confirmed control planes, keeps its limits on
disk (refusing everything if that file is damaged), and locks its state while it changes it.

`/v1/peer` takes at most 8 joins at once, and 2 from one address, with messages and frames capped at 256 KiB. The
address is the connection's own, unless it comes from a proxy you list in `control.yaml` (`trusted_proxies:
[10.42.0.0/16]`), whose last X-Forwarded-For entry is then believed. List only the proxies themselves where you can:
anything in a listed range can claim any address.

## The link

Once both sides are active, the control plane that joined dials the inviting control plane's address and keeps a link up; the inviting
control plane never dials, and accepts a link only from a peer that joined it. Messages go both ways over that one link, as
`peer/send` requests (`{fx, from, to, text, deadlineMs}`) answered `{result: "delivered"}`, `"not delivered"`, or
`"pending"`: for a federation ID another request is still deciding, or for a message whose delivery may have gone in
(its session's answer timed out), then and to every resend of it, so it's never delivered twice. `deadlineMs` is how
long the sending control plane still waits, at most ten seconds; the receiving control plane delivers within it, so it never hands over
a message nobody waits for the answer to. Each control plane answers at most eight at once on a link.

- **Authenticated by both signers.** The joining control plane says hello with a nonce and ephemeral keys, the inviting control plane
  answers with its card, and each proves itself with a link proof from its own signer over everything said. The
  inviting control plane's signer signs only once the joining control plane's card and proof check out against the key history pinned
  for it, so a stranger who dials in never gets a signature. Each signer signs link proofs only for control planes a person
  confirmed on it, only for the side it took in the join (the joiner dials, the inviter accepts), at most 12 an hour
  for one peer and 60 an hour in all. The joining control plane names itself in its hello, so a control plane that isn't an active
  peer (or was suspended) is refused before either signer signs anything, with one generic refusal that says nothing
  about which control planes are peers.
- **Encrypted, post-quantum.** The key exchange is hybrid, X25519 and ML-KEM-768 (FIPS 203) together
  (`fleetlayer-peer-link/2`), so a recorded link can't be read later by breaking X25519 alone; there's no classical
  fallback. Every frame after the handshake is encrypted with ChaCha20-Poly1305, one key each way, and a frame that's
  replayed, reordered or forged closes the link. This is on top of TLS, so a proxy or tunnel in between sees only
  encrypted frames.
- **Versioned.** Before dialling, the joining control plane reads the other control plane's public `GET /v1/contracts`. When it lists the
  peer link, the hello carries the versions this control plane speaks and the answer the one they'll use, and both are bound
  into the handshake's transcript, so a change to either on the way makes the proofs fail. A control plane with no version in
  common is told which side to upgrade ([Versions and compatibility](compatibility.md)). Once two control planes have agreed a
  version, each pins it and, once the pin has held for a day, refuses a handshake from the other that comes without one
  or agrees a lower one, so nobody in between can quietly take the link back to the older handshake, while a peer
  rolled back within the day still links; each such refusal sends `peer.downgrade` on `access`. A peer rolled back on
  purpose later links again after `fleetlayer admin peer unpin <name>` on the refusing control plane. A control plane from before this is dialled as before, with a warning in the log when the first
  dial finds no contract.
- **Kept up.** A ping every 30 seconds; 75 seconds without a word closes it. The joining control plane links again on a new
  socket every hour, with new keys and new proofs, and reconnects after a failure with backoff (from a second, doubling
  to five minutes, with some randomness; at least five minutes after a failure once its own signer had signed; an
  hour, doubling to six, after the other control plane refused the link or suspended it). More than four links in ten minutes,
  counted on either side, holds that peer off for fifteen and sends `peer.flapping` on `access`. A peer that stops
  reading is dropped after ten seconds, and a request it doesn't answer fails after a minute.
- **Closed** at once when either side suspends or removes the peer, when the peer's card expires, when a refreshed
  card doesn't extend the key history pinned for it, or when it no longer has the key the link was proven with live.
  A card is kept only once the link's proof checks out, and never replaced by an older one.
- **Health.** An active peer with no link for ten minutes, or whose card expires within a day, is a problem in the
  control plane's `/healthz`, on both sides.


## Messages across

An agent writes to a peer's agent by adding the peer's name to its address: `<tab>@<node>@<peer>`, the tab and node
as the peer names them.

```sh
fleetlayer msg send --to "desk@home@acme" "We've shipped the fix for your ticket."
```

Nothing crosses until **both admins pair the two agents**, each on their own control plane. Neither side takes the other's
word for who may write to whom:

```sh
# on your control plane: your pitch@laptop may write to acme's desk@home first; acme's desk may write back
fleetlayer admin peer pair add acme --local pitch@laptop --remote desk@home

# on acme's control plane: their desk may only answer your pitch, within 24 hours of a message from it
fleetlayer admin peer pair add yours --local desk@home --remote pitch@laptop --send reply

fleetlayer admin peer pair list             # the pairs, and each reply window that's open
fleetlayer admin peer pair remove acme --local pitch@laptop --remote desk@home
```

`--send` is `start` (may write first, the default), `reply` (only within 24 hours of the other agent's last delivered
message) or `none`; `--receive no` stops the other agent writing to this one and closes its reply window. A message
crosses only when the sending side allows it (a pair that sends, or a reply within its window, and the
[access policy](access-control.md)'s rules for messages, so `deny` and `only` rules bind) and the receiving side does
too (a pair that receives). A reply-only pair stays open as long as the other agent writes at least once a day: each
delivered message opens a new 24 hours. Pairs belong to the peer's control plane, not its name: removing the peer (or a pair)
takes its pairs and reply windows with it, and a control plane joined later under the same name starts with none.

**An agent that talks to another fleet gets a node of its own.** The node is the trust boundary: every session on the
node of a paired agent (its other tabs, its shell, its plugins) counts as that agent, and the whole node is held in.
It may send messages and read its own events, watches and instructions, and nothing else through the control plane:
no shared tools or commands, no starting, answering or reading other sessions, no publishing or subscribing, no pages
or shares. It writes to your own sessions only through a local pair an admin made (`peer pair add '' --local
desk@desk-box --remote cigen@build`), and what it writes there arrives as outside data, marked "(talks to other
fleets)". A message to a peer goes as the paired agent whichever session on its node sends it.

So `peer pair add` (and `peer open`, below) refuse, unless you give a reason:

- a node that runs other sessions (`--allow-shared-node --why "…"`): they'd all be held in;
- an agent the access policy lets reach things another fleet mustn't steer it into (tools or commands on other
  nodes, reading or answering other sessions), or a node that shares tools or commands, has secrets delivered to it
  (other than its Claude or Codex sign-ins) or holds the control plane signer (`--allow-privileged --why "…"`);
- a node that hasn't yet said what it shares: start it first.

The privileged check runs again, from the running control plane, before each message to the agent and each it sends,
so a grant added later stops it until an admin pairs it again with `--allow-privileged`. The usual setup: a separate
Unix user with its own node token, and a role in the policy that denies everything but messages.

**What the receiving agent sees.** Always outside data, whatever the other control plane says: the message is framed like
any outside text, from a sender whose label starts with Fleetlayer's words, then the agent and where a reply goes, as
in `the connected fleet "yours" (peer): pitch (laptop); reply to pitch@laptop@yours`. A tab or node over 32
characters, or with anything but letters, digits, `.`, `_`, `-` and single spaces, is shown quoted, escaped and cut,
and the reply address is left out when it wouldn't fit whole.

**What the sender learns:** only whether the message was delivered, never why not, nor whether such an agent exists,
and never anything the other control plane wrote. With no pair on its own side, the sender is told there's no such session.
With no answer within ten seconds, it's told so: the message may still arrive, and sending the same text again within
ten minutes of its first send takes the same federation ID, so it's answered from the other side's record, never
delivered twice. A send that reaches the other side while an earlier one of the same text is still being decided is
told it may still arrive, never that it wasn't delivered.

**Limits.** A message is at most 16 KiB. Each control plane takes at most 120 messages an hour from one peer, counted in
memory before anything else (refused ones count too); a peer that keeps sending past it (600 refused in a minute) has
its link closed. One pair carries at most 30 an hour and 300 a day each way. Each control plane answers at most eight of a
peer's messages at once on a link.

**Records.** Each side writes every message to its own audit log under one federation ID (`fx_` and 16 hex digits),
the same on both sides: its names for both agents, the length, and an HMAC of the text with a key of the control plane's own,
never the text. A name the peer sent that no pair matches is recorded only as "an unpaired name", its length and its
HMAC, since the peer chose it; refusals for being over the hourly limit are recorded once a minute. Messages across
never go into the local message log.

### The front desk: an agent open to collaborators

A guest you [promoted](#promoting-a-guest) to collaborator can have any of its agents write to an agent you open to
collaborators:

```sh
fleetlayer admin peer open front@desk-box --to collaborators
fleetlayer admin peer close front@desk-box --to collaborators
```

An open agent may reply to them within 24 hours, and its node is held in like a paired agent's, with the same checks.

## Guests: a public door

A door lets any control plane join yours as a **guest**, with no invite and no codes: you give out one link, and whoever
follows it gets very little. A guest reaches only the agents you open to its door, everything it sends arrives as
outside data under tight caps, and it's gone after 48 hours unless you promote it.

**Open a door** on the inviting control plane. It needs `peer_address`, and a signer that runs as its own Unix user, on its own
node: a door is refused, and every guest join with it, while the signer's node runs agent sessions or has a harness to
start them, or runs as the same Unix user on the same machine as a node of the default tenant that does (online or
not), since a guest's proofs would come from a key those agents could read. Each node reports a hash of its machine's ID
and Unix user (on macOS the hardware UUID); this check catches a signer set up in the wrong place by mistake, not a
node that lies about itself, and it knows only nodes that have connected since they began sending it. Behind a proxy or a tunnel, set `trusted_proxies`, or every guest comes from the
proxy's address and they all share one address's allowance (`peer guests open` says so).

```sh
fleetlayer admin peer guests open cigen --message "Talk to us about cigen" \
  --interviewers intake-1,intake-2 --interviewer-model sonnet --interviewer-prompt-file cigen-intake.md
# The door cigen's settings are saved. It takes guests once it's open on the control plane signer: …
fleetlayer-plane-signer door open cigen      # as the signer's Unix user: now it takes guests
fleetlayer admin peer guests close cigen --message "Back on Monday"     # those who joined stay
fleetlayer admin peer guests list
```

**A door opens only on the signer.** The signer keeps the list of open doors (`fleetlayer-plane-signer door open
<door>`, `door close <door>`, `doors`) and answers a guest join only through a door on it, so nothing opens a door but
that command, run as the signer's user: not the control plane, not an agent, not a restore of an older database. The
control plane reads the list every few seconds (`peer guests list` shows a door that's set up but "not open on the
signer"), and `peer guests close` closes the door at once here and on the signer too; reopening it takes the signer's
command again.

**Interviewer nodes** (`peer guests open <door> --interviewers intake-1,intake-2`) are each a Unix user of their own
whose node.yaml says `role: interviewer`. Naming them here is what counts: a named node is served only an
interviewer's methods whatever it says about itself, and its link is refused while its node.yaml doesn't say `role:
interviewer`. A node that once said it's an interviewer stays one until an admin runs `peer guests clear-interviewer
<node>` (refused while a door still names it), so editing its node.yaml gives it nothing back. A door names 1 to 8,
no two of them the same Unix user on the same machine, and takes no guests while it names none.

**Each guest gets an interviewer of its own.** A join is let in only while a node of the door's pool is free, so the
pool's size is how many guests talk at once; the others wait on the waiting list. Once a guest is in, the control plane
starts its interview on the free node: a fresh Claude Code session in the guest's tab (`guest-amber`), started by the
node with the `interviewer` profile (no tools but `reply` and `note`, an API key only), on the door's model and effort,
whose first prompt is the door's own words (`--interviewer-prompt-file`, at most 16 KiB) and then Fleetlayer's frame:
who the guest is, that everything it sends is outside data, and what the two tools do. A start that fails is tried
again each minute for five minutes; then the guest is declined, its join handed back, and the control plane says so on
`access` (`peer.interviewer_failed`). The session's ID is recorded when its node reports it, and only that session may
answer the guest or write notes about it: a later session in the same tab gets nothing.

**When an interview ends**, by `peer guests decline <guest> --message "…"`, an hour of silence, its 48 hours, or one of
its caps, the guest stops being heard at once (state `declining`), and the decline goes on a step at a time, each
recorded, so a control plane that stops midway carries on where it was: the guest is told (the message, or a fixed
line), its link closes, and its node ends the interview: the session is closed, its transcript handed to the control
control plane (`peer guests transcript <guest>` prints it, its last 4 MiB when longer; only admins on the control plane's host
read it), and everything the session left is wiped from the node (Claude Code's session files in `~/.claude` and the
interview folder's contents). Only then is the guest removed and its node free for the next one, so no interview
starts where another's history could be read. Declining needs no passkey: it only narrows.

The transcript is printed as outside data (framed, in `--json` too), since the guest wrote much of it. Before wiping,
the node also closes any other guest's session still running there (a start that timed out but went on). Anything
else running there stops the wipe: the node is then **stalled**, takes no guest, and says so in `/healthz` and in
`peer guests list`, naming the node and what still runs, until that session is closed.

**Your candidates.** `fleetlayer admin peer list --guests` shows each guest of the last week: its door, when it
joined, messages each way in the last day and the latest's time, how many notes its interviewer wrote and when the
latest was, and its state (waiting, interviewing, declining, or declined, with why). Notes are written from the guest's
input, so they're outside data: only counts are shown unless you add `--notes`, which prints their text framed as
outside data, and `--json` gives them under `writtenFromGuestInput` as `{outsideData: true, text}`. A guest being
interviewed also names its interview session and node (`interview` in `--json`), so you can watch it. The dashboard's
**Guests** page shows the same, with each guest's notes folded away and marked as outside data, a Decline button, and
a Promote fold (the button to approve it on your device, and the signer's command); the name of a guest being
interviewed opens its interview session.

### Promoting a guest

A guest you want to keep becomes a **collaborator**: it no longer expires, and any of its agents may write to the agents
you [open to collaborators](#the-front-desk-an-agent-open-to-collaborators). Only the control plane signer promotes: by a
command run as its own Unix user, as with confirming a join or opening a door, or from your approver device, which the
signer checks itself.

```sh
fleetlayer-plane-signer promote fp_…        # on the signer's machine, as its user
```

`fleetlayer admin peer promote guest-amber` never promotes by itself: it prints that command, naming the guest by its
control plane's fingerprint, with the name it asked for labelled as its own words. Nothing a guest says, and nothing the control
control plane does, makes a collaborator.

**From your device.** Press **Approve on my device** in the guest's Promote fold on the Guests page, and approve the
request on your Mac or phone with Touch ID or Face ID (the [approver app](approvals.md)). What the device shows is the
control plane signer's own text, built from its records alone: the guest's control plane, the name it asked for and the door it came
through (both from its join), how long ago it joined, and a **read-back code**, three words the Promote fold shows you
too. Its operator sees the same words on their own fleet: under **Fleets you joined as a guest** on their Guests page,
in `fleetlayer admin peer list`, or `fleetlayer-plane-signer peers` on their signer. Ask them to read theirs out before you approve: it's how you know the
guest you're promoting is the one you've been talking to. The signer then checks the approval by itself: the text is
the one it gave, the challenge is its own and less than ten minutes old, and the signature is from a device key pinned
in its own node.yaml, which the sign-in service still pins for your fleet with the same fingerprint. It refuses a guest
that joined less than 30 minutes ago, and promotes at most three from a device a day (the command has no limit). A
passkey or a click can't approve it.

Set it up once, on the signer's machine as its user. Look up each device's key (its ID, `apk_…`, is on the dashboard's
Access page) and compare the fingerprint it prints with the one the device shows for itself:

```sh
fleetlayer-plane-signer approvers add apk_… --issuer https://signin.example.com
```

It prints the entry to add under the plane-signer plugin's `config` in the node's node.yaml; restart the node to take
it:

```yaml
promote_approvers:
  issuer: https://signin.example.com     # your sign-in service
  tenant: t_…
  keys:
    - id: apk_…
      sign_fingerprint: "…"
  # ca_file: /path/to/ca.pem             # a private sign-in service's CA, in place of the system's
```

Without `promote_approvers`, the button says so and shows the command. The signer fetches the key from the sign-in
service itself, so where its role's [network access rules](egress.md) are enforced, allow that host. A removed device
stops at once (the sign-in service answers 404); taking it out of node.yaml stops it too. Within a few seconds of the
signer's promotion the
control plane takes it: the guest's interview ends (its transcript is kept, its node wiped) and its notes stay. The
signer keeps at most 5 collaborators at once, refuses anything but a guest, and never counts a collaborator as a
confirmed control plane.

The control plane checks the signer's list every few seconds while it has guests or collaborators (so on every start
and after a restore of its database): a collaborator the signer has as a guest is narrowed back to one, and one the
signer doesn't list at all is removed. `fleetlayer admin peer demote <collaborator>` narrows one to a guest at once
and asks the signer to demote it too (`fleetlayer-plane-signer demote` does the same on the signer's side). A demoted
guest reaches only its interview, which has ended, so it's declined once it's been quiet for an hour.

**What keeps an interview in bounds.** A reply or note that looks like it holds a credential (a key or token in a
well-known format, a 1Password or OpenBao reference) or a private hostname or address is withheld, and the control plane says
so on `access` (`peer.interview_withheld`, naming the kind, never the text). An interview ends after 60 answers, or once
its guest has sent it 256 KiB of text, which keeps the session's context bounded; the guest is declined and its
session closed. Each interviewer node runs interviews on an API key of its own, never the fleet's Claude accounts: put
one with a spending limit in `~/.config/fleetlayer/interviewer-api-key` in the node's home, readable only by its Unix
user. The node refuses to start an interview without it.

The link ends with your control plane's ID, so the joining side checks it's talking to your control plane and not whoever holds the
address. `https://<host>/join/<door>` describes the door to anyone who asks (your control plane's card, where to join, open or
closed, and its message); expose `/join/` through the same proxy as `/v1/peer`.

**Join by a door** on the other control plane, with the link:

```sh
fleetlayer admin peer connect 'https://fleet.example.com/join/cigen#fp_…' --guest-name amber
# Joined cigen (fp_…) as its guest, for 48 hours unless they promote you.
```

It calls the other control plane by the door's name (`--name` for another) and asks to be called `guest-amber` there
(`--guest-name`; from its control plane ID otherwise). Nothing on the joining control plane is opened to the inviter: your agents may
write to its agents you pair them with (`peer pair add cigen --local … --remote … --send start`) and hear back only
from agents they wrote to in the last 24 hours. A closed door says so, with its message, cleaned and cut short:
`The connected fleet at fleet.example.com (plane fp_abcdefg…) isn't taking guests now. Its message: "Back on Monday"`.

A guest whose interview goes quiet is declined: an hour after joining, and from then on, it stays only while the last
hour holds both a message from it and an answer to it. Each join does a small proof of work tied to the door, a
challenge that changes every ten minutes and the joining control plane: 18 bits for a new door (`--pow <bits>`, at most 24, 0
for none; opening a door again keeps its value unless `--pow` is given), a moment for one joining control plane and much more
for a stream of throwaway control planes.

**What a guest may do here:** write to its interview, `interview@<door>@<peer>` on its side (`interview@cigen@cigen`),
and nothing else: the control plane delivers it to that guest's own interviewer, and no other agent here takes a
guest's messages, paired or opened. The interviewer's answers come back from `interview@cigen`, to the agent that
wrote last (or one it names that wrote in the last day). At most 30 messages an hour and 60 a day in all, 8 KiB each, from at most two of its agents. A door takes at most 600 messages a day from all its guests together, and its
agents send them at most 300 answers a day, so a crowd of guests can't run up your agents' turns. The caps are shared,
not split per guest: a handful of busy guests can use a door's day up for everyone, the price of a fixed ceiling on
your agents' work. Once the answers are used up, a guest still writing isn't declined as quiet. Its
messages arrive labelled `the connected fleet "guest-amber" (guest, door cigen): pitch (laptop); reply to …`.

**Caps and the waiting list.** Guest joins have their own path, `/v1/peer/guest`, with their own connection slots (8
at once, 2 from one address) and five seconds for each step, so strangers never take the capacity your peers' links
use; each step has five seconds, whatever else the guest sends meanwhile. One address (an IPv6 /64) may have one guest
joined at a time and make 2 guest joins a day, and its wider block (an IPv6 /48, an IPv4 /24) 2 at a time and 4 a day;
a join is counted when it's let in, before any wait, and handed back when the refusal is the control plane's own (the signer
busy or set up wrongly, the door closed while it waited, the waiting list full), so a guest isn't charged for it. A wait
the guest leaves or outlasts stays counted, and so does a join the signer did its part for and then ran out of guest
joins: otherwise waiting, or starting joins while the signer is out of them, would cost nothing. A join
whose address isn't an IP address (a misconfigured proxy) is refused. With 20 guests already joined, a join waits on a
waiting list of 50 (one place per address), first come first served, for four minutes at most, holding no connection
slot, and nothing is signed while it waits; when the waiting list is full too the control plane says so on `access`
(`peer.guests_full`, at most once an hour). The signer counts its own guest-join allowance (5 an hour) only when a guest's proof
checks out, so control planes that start and never finish can't spend it; when it runs dry the control plane says so on `access`
(`peer.guest_pool_dry`). Anyone can make control plane keys, so throwaway control planes can use the daily allowance up: the limits keep the signer's
work and your agents' attention bounded, not strangers out.

**How a guest join works**, at `/v1/peer/guest`:

1. The joiner's signer makes its nonce; the joiner sends `peer/guest_join {protocol, door, plane, nonce, card, name}`.
   The inviter checks the door, the address's allowance and the guest count (or waits), and its signer checks the
   card and makes its own nonce: `{nonce, card}`. Nothing is signed yet.
2. The joiner checks that this card is the control plane the link and `/join` named (by ID and key history, since cards are
   re-signed hourly). Its signer computes the transcript itself (the protocol, the door's address, both control plane IDs,
   both nonces, both cards and the name asked for) and signs a guest proof: `peer/guest_prove {proof}`.
3. The inviter's signer checks that proof over the transcript it computes itself, then signs its own and adds the
   joiner to its list as a `guest`; the control plane keeps the peer (trust `guest`, its door, 48 hours) and answers
   `{proof}`.
4. The joiner's signer checks the inviter's proof and adds it as `joined`; the joiner keeps the peer and dials the
   link, as for any peer.

A guest proof is signed in its own domain and names its door and protocol, so it can't pass for a join proof or a link
proof, and a replayed exchange finds nothing held on either signer. Each signer ends `guest` and `joined` entries
after 48 hours on its own clock, whatever the control plane says, and signs link proofs for them only on their side (a
guest is accepted, a control plane joined as one dials) and within their own limits, apart from your peers'. A control plane
taken over can make guests on its own control plane's behalf within those limits, but never a confirmed peer. Refusals reach
the guest as fixed codes, worded by its own control plane; why is only in the inviter's audit log.

Removing a guest or a control plane joined as one (`peer remove`, a silent guest declined, its 48 hours ending) tells the signer
to forget it too, within ten seconds, keeping it out for a day; `fleetlayer-plane-signer forget <plane>` there lets it
join again sooner. A join that fails on our side after the signer recorded it is forgotten with no day out.

