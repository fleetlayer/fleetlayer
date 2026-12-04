# Connected fleets

Two Fleetlayer control planes can join, so that later their agents can message each other across them: your own
fleet and your company's, or two companies working together. Each side stays in charge of its own fleet. A connected
fleet is called a peer here.

Joining needs [plane identity](plane-identity.md) on both sides: each plane proves who it is with its own key, held by
its signer, never by the control plane.

> [!NOTE]
> Joining and the link between two active peers are here: invites, the codes each admin types, the list of peers,
> and an encrypted link that stays up between them. Messages across the link come in the next release. Until then a
> joined peer can't reach anything on your plane.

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
plane never dials, and accepts a link only from a peer that joined it. Messages will go both ways over that one link.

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

