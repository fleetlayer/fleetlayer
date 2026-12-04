# Connected fleets

Two Fleetlayer control planes can join, so that their agents can message each other across them: your own fleet and
your company's, or two companies working together. Each side stays in charge of its own fleet. A connected
fleet is called a peer here.

Joining needs [plane identity](plane-identity.md) on both sides: each plane proves who it is with its own key, held by
its signer, never by the control plane.

Joining by itself lets nothing through: a message crosses only between two agents both admins paired, each on their
own side ([Messages across](#messages-across)).

## Set it up

Each plane needs a signer (`plane_signer` in `control.yaml`, see [Plane identity](plane-identity.md)). **Only the
inviting plane needs an address** other planes can dial, in `control.yaml`; the joining plane always dials out and can
stay completely private (no address, no open port, no tunnel):

```yaml
peer_address: wss://fleet.example.com/v1/peer
```

`/v1/peer` is on the control plane's API port. Expose it through the same proxy as the rest of the API, over TLS.
Joining needs no token: the invite and the plane keys are the proof. The joining plane sends the invite's secret in
its first message, so TLS must run from the joining plane to your proxy and on to the control plane over a network you
trust: anyone who can read that traffic could use the invite up first (they still couldn't join, since the codes
wouldn't match, but the invite would be gone).

Joining dials only public addresses. For two planes on one network (a home lab, tests), allow loopback and private
addresses with `peer_private_addresses: true`.

## Join two planes

1. **On the inviting plane**, make an invite, naming the other plane as you'll call it:

   ```sh
   fleetlayer-control peer invite acme
   ```

   It prints an invite (`fli_…`), good once, for an hour (`--hours` up to 168). Give it to the other plane's admin
   privately. Only a hash of its secret is kept.

2. **On the joining plane**, join with it, naming the inviting plane as you'll call it:

   ```sh
   fleetlayer-control peer join fli_… home
   ```

   The two control planes check each other's cards and keys, each pins the other's key history, and each plane's
   signer records the join as pending.

3. **Each admin types the other's code, on their own plane's signer.** The codes come from the signer, never from the
   control plane, and only the signer's own Unix user can confirm, so a control plane someone has taken over can't
   join a plane by itself. On each side, as the signer's user:

   ```sh
   fleetlayer-plane-signer peers
   # fp_…  pending (58 min left)  your code: river cabin lunar wheat
   ```

   Check that the plane ID beside the code is the one the other admin gives you. Read your code to them over a call
   or a chat you trust, and type theirs:

   ```sh
   fleetlayer-plane-signer confirm fp_… maple orbit stone tiger
   ```

   The right code confirms the plane on that signer, and the control plane makes the peer active within ten seconds.
   Typing your own code is refused and changes nothing. Any other code ends the join on that side, and the inviting
   side makes a new invite. A join nobody confirms within the hour is dropped, on the signer and the control plane.

The codes catch a join where someone in between swapped a key: the two screens would then show codes that don't
match. Each code comes from both plane IDs as well as the join, so a control plane someone has taken over can't reuse
an honest join to confirm a plane of its own: its code would differ. Whoever moves second can't steer the codes, because the joining plane commits to its values before it sees the
inviting plane's.

## Manage peers

```sh
fleetlayer-control peer list           # name, state, plane ID, and each pending peer's code
fleetlayer-control peer suspend acme --reason "investigating"
fleetlayer-control peer resume acme
fleetlayer-control peer remove acme    # forgets its keys; its row stays in the list with --all
```

After `peer remove`, run `fleetlayer-plane-signer forget <plane>` on the signer too, so it stops signing link proofs
for that plane.

A peer belongs to the tenant it joined (`--tenant`), and a plane can be a peer of only one tenant here. Every change
goes into the audit log, and the control plane publishes `peer.changed` on the `access` channel for each one,
including those made with `fleetlayer-control`.

## What a peer record holds

| Field | What it holds |
|---|---|
| name | what this plane calls the peer |
| plane ID | the peer's ID, which comes from its keys and never changes |
| tenant | the tenant here the peer belongs to |
| state | `pending`, `active`, `suspended` or `removed` |
| role | whether this plane invited or joined |
| history | the peer's key history as pinned at the join; a later card must extend it |
| card | its last public card |
| transcript | what the join said, hashed; both codes come from it |
| address | where to dial it, when it gave one |
| confirmed by | the plane signer, and when it confirmed |
| suspension | why, when it's suspended |

A peer's name, and anything its card says, are labels for people. They never become grants, policy names or
identities on your plane.

## How a join works

The joining plane dials the inviting plane's `peer_address` and they exchange two JSON-RPC requests over a WebSocket.
The nonces and proofs come from each plane's signer, never from the control planes, which only carry them:

1. `peer/join_commit {protocol, secret, commit}`: the invite's secret, which the inviting plane checks against the
   hash it kept and uses up, and the joining signer's commitment to a nonce it made, its plane's card, the secret's
   hash and the inviting plane's ID. The inviting signer keeps the secret's hash and makes its own nonce only now, once
   it holds the commitment, and the answer is that nonce and its card.
2. `peer/join_reveal {nonce, card, proof, address}`: the joining signer opens its commitment and proves, with its
   signature over the transcript naming the inviting plane. The inviting signer checks the opening, the card and the
   proof itself, and answers with its own proof.

The transcript hashes the invite's secret, both cards, the commitment and both nonces. Each code is four words of the
BIP 39 English list from the side's role, both plane IDs and the transcript. Because each signer makes its own nonce,
and the joining one commits before it sees the other's, no one (not even a control plane someone has taken over) can
search for values that make the codes come out as they like: every input of the transcript is fixed by a signer before
the other side's nonce is revealed, so each join is one guess in 2^44. A signer answers at most 2 joins an hour, and
counts answered joins that were never finished (`fleetlayer-plane-signer peers` shows the total; each is in its log).

Each signer keeps its own list of joined planes, which a control plane can't edit: pending until a person confirms
one there, then confirmed. A join that ended (a wrong code, or nobody confirmed it within the hour) keeps its plane
out for a day, or until `fleetlayer-plane-signer forget`, and a plane on the list can't start another join. Starting a
join counts toward a limit of 5 an hour. The signer signs link proofs only for confirmed planes, keeps its limits on
disk (refusing everything if that file is damaged), and locks its state while it changes it.

`/v1/peer` takes at most 8 joins at once, and 2 from one address, with messages and frames capped at 256 KiB. The
address is the connection's own, unless it comes from a proxy you list in `control.yaml` (`trusted_proxies:
[10.42.0.0/16]`), whose last X-Forwarded-For entry is then believed. List only the proxies themselves where you can:
anything in a listed range can claim any address.

## The link

Once both sides are active, the plane that joined dials the inviting plane's address and keeps a link up; the inviting
plane never dials, and accepts a link only from a peer that joined it. Messages go both ways over that one link, as
`peer/send` requests (`{fx, from, to, text}`) answered `{result: "delivered"}` or `"not delivered"`; each plane
answers at most eight at once on a link.

- **Authenticated by both signers.** The joining plane says hello with a nonce and ephemeral keys, the inviting plane
  answers with its card, and each proves itself with a link proof from its own signer over everything said. The
  inviting plane's signer signs only once the joining plane's card and proof check out against the key history pinned
  for it, so a stranger who dials in never gets a signature. Each signer signs link proofs only for planes a person
  confirmed on it, only for the side it took in the join (the joiner dials, the inviter accepts), at most 12 an hour
  for one peer and 60 an hour in all. The joining plane names itself in its hello, so a plane that isn't an active
  peer (or was suspended) is refused before either signer signs anything, with one generic refusal that says nothing
  about which planes are peers.
- **Encrypted, post-quantum.** The key exchange is hybrid, X25519 and ML-KEM-768 (FIPS 203) together
  (`fleetlayer-peer-link/2`), so a recorded link can't be read later by breaking X25519 alone; there's no classical
  fallback. Every frame after the handshake is sealed with ChaCha20-Poly1305, one key each way, and a frame that's
  replayed, reordered or forged closes the link. This is on top of TLS, so a proxy or tunnel in between sees only
  sealed frames.
- **Kept up.** A ping every 30 seconds; 75 seconds without a word closes it. The joining plane links again on a new
  socket every hour, with new keys and new proofs, and reconnects after a failure with backoff (from a second, doubling
  to five minutes, with some randomness; at least five minutes after a failure once its own signer had signed; an
  hour, doubling to six, after the other plane refused the link or suspended it). More than four links in ten minutes,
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

Nothing crosses until **both admins pair the two agents**, each on their own plane. Neither side takes the other's
word for who may write to whom:

```sh
# on your plane: your pitch@laptop may write to acme's desk@home first; acme's desk may write back
fleetlayer-control peer pair add acme --local pitch@laptop --remote desk@home

# on acme's plane: their desk may only answer your pitch, within 24 hours of a message from it
fleetlayer-control peer pair add yours --local desk@home --remote pitch@laptop --send reply

fleetlayer-control peer pair list           # the pairs, and each reply window that's open
fleetlayer-control peer pair remove acme --local pitch@laptop --remote desk@home
```

`--send` is `start` (may write first, the default), `reply` (only within 24 hours of the other agent's last delivered
message) or `none`; `--receive no` stops the other agent writing to this one and closes its reply window. A message
crosses only when the sending side allows it (a pair that sends, or a reply within its window, and the
[access policy](access-control.md)'s rules for messages, so `deny` and `only` rules bind) and the receiving side does
too (a pair that receives). A reply-only pair stays open as long as the other agent writes at least once a day: each
delivered message opens a new 24 hours. Pairs belong to the peer's plane, not its name: removing the peer (or a pair)
takes its pairs and reply windows with it, and a plane joined later under the same name starts with none.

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
  (other than its Claude or Codex sign-ins) or holds the plane signer (`--allow-privileged --why "…"`);
- a node that hasn't yet said what it shares: start it first.

The privileged check runs again, from the running control plane, before each message to the agent and each it sends,
so a grant added later stops it until an admin pairs it again with `--allow-privileged`. The usual setup: a separate
Unix user with its own node token, and a role in the policy that denies everything but messages.

**What the receiving agent sees.** Always outside data, whatever the other plane says: the message is framed like
any outside text, from a sender whose label starts with Fleetlayer's words, then the agent and where a reply goes, as
in `the connected fleet "yours" (peer): pitch (laptop); reply to pitch@laptop@yours`. A tab or node over 32
characters, or with anything but letters, digits, `.`, `_`, `-` and single spaces, is shown quoted, escaped and cut,
and the reply address is left out when it wouldn't fit whole.

**What the sender learns:** only whether the message was delivered, never why not, nor whether such an agent exists,
and never anything the other plane wrote. With no pair on its own side, the sender is told there's no such session.
With no answer within ten seconds, it's told so: the message may still arrive, and sending the same text again within
ten minutes is answered from the other side's record, never delivered twice.

**Limits.** A message is at most 16 KiB. Each plane takes at most 120 messages an hour from one peer, counted in
memory before anything else (refused ones count too); a peer that keeps sending past it (600 refused in a minute) has
its link closed. One pair carries at most 30 an hour and 300 a day each way. Each plane answers at most eight of a
peer's messages at once on a link.

**Records.** Each side writes every message to its own audit log under one federation ID (`fx_` and 16 hex digits),
the same on both sides: its names for both agents, the length, and an HMAC of the text with a key of the plane's own,
never the text. A name the peer sent that no pair matches is recorded only as "an unpaired name", its length and its
HMAC, since the peer chose it; refusals for being over the hourly limit are recorded once a minute. Messages across
never go into the local message log.

### The front desk: an agent open to collaborators

A peer an admin promoted to collaborator (with guest doors, coming next) can have any of its agents write to an agent
you open to collaborators:

```sh
fleetlayer-control peer open front@desk-box --to collaborators
fleetlayer-control peer close front@desk-box --to collaborators
```

An open agent may reply to them within 24 hours, and its node is held in like a paired agent's, with the same checks.
