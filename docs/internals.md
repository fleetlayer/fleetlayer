# Internals: how it works, checked every way it can go

Some of Fleetlayer's parts go wrong only when steps happen in an unlucky order: two devices editing the same file, a
person saving while a sync is halfway through, a message arriving twice. Tests rarely hit those orders. So for these
parts Fleetlayer keeps a small model of the protocol, in Rust, and a model checker
([stateright](https://github.com/stateright/stateright)) tries every ordering of its steps for a small setup and
reports the shortest run that breaks a rule. The models live in `crates/fleetlayer-models`, and their checks run with
the tests on every push, so a model can't quietly drift from the code it describes.

**What "checked every way it can go" means.** For each part, the checker visits every state the model can reach, by
every interleaving of its steps, within the model's bounds: two devices sharing one file, two lock holders, a message sent
twice, a restart or two (each section gives its model's setup). Every rule holds in all of them. It doesn't cover a setup bigger than the bounds
(a bug that needs three devices), timing and speed (only the order of steps), or code the model leaves out: each
section says what that is. The model and the code are tied by tests and by review, not by the checker itself.

**How to read a section.** It starts with how the part works: a state machine drawn from every state its model
reaches, so it shows only what can really happen. Then the rules it keeps, what the checker found when a fix was
switched off (the shortest run that broke a rule, as a sequence diagram), and what the model leaves out. Every diagram
on this page is drawn from the models by the tests, never by hand.

Which part each section covers:

<!-- generated: internals-map -->
```mermaid
flowchart LR
    device["Device"] -- "Folder sync" --- server["Sync server"]
    holder["Lock holder"] -- "Leases" --- authority["Lease authority"]
    plane["Control plane"] -- "Key history" --- peer["Another fleet's control plane"]
    plane -- "Messages to it" --- peer
    sender["Sending session"] -- "Messages" --- node["Target's node"]
    node -- "Held messages" --- session["Paused session"]
    node -- "Switching agents" --- plane
    node -- "Sealed names" --- plane
    node -- "Rules for single sessions" --- plane
    dashboard["View-only dashboard"] -- "Browser keys" --- plane
```
<!-- end generated -->

## Folder sync: no write is lost

**How it works.** Fleetlayer's own folder sync (in development: nothing uses it yet) mirrors a plain folder into an
end-to-end encrypted sync engine on each device. Each round the mirror pushes what changed on disk into the engine,
syncs with the server, and pulls what changed elsewhere back to disk. People and agents keep writing files the whole time, between any two of those steps.

**The model:** two devices, one file, the server. A person on each device may write the file twice or delete it once,
at any moment. Each mirror runs its round one disk or engine operation at a time: scan, read, sync, check, write,
note. The engine behaves as the real one does: a sync is one transaction, two edits merge, and a delete beats an edit
the server received after it. A second setup links a device that already has its own file at the same path.

**The rule:** no write is lost. Every version a person wrote must, at every moment, still be somewhere (on a disk, in
an engine, on the server, in a conflict copy) or have been merged into something that is, unless a person deleted it
after seeing it. Keeping every version on the server isn't enough: a version only the history remembers is lost to
the people using the folder.

**The steps** each device's mirror takes, as the checker found them:

<!-- generated: sync-folder-steps -->
```mermaid
stateDiagram-v2
    [*] --> Idle
    Adopt --> Idle
    Idle --> Read
    Idle --> Sync
    Merged --> Sync
    Merged --> Write
    Note --> Idle
    Pull --> Adopt
    Pull --> Idle
    Pull --> Remove
    Pull --> Write
    Read --> Merged
    Read --> Sync
    Remove --> Idle
    Sync --> Pull
    Write --> Note
```
<!-- end generated -->

### What it found

The first model of the mirror as it was found runs that lose a write. Each fix below is in the mirror or the engine
now, and the model keeps each as a switch: turn any one off and the checker finds a run that loses a write again (the
test `each_guard_prevents_a_lost_write`).

- **Swap, then check.** The mirror checked a file was unchanged, then replaced or removed it. A save landing between
  the two was overwritten. Now it swaps its file into place in one step (Linux's `RENAME_EXCHANGE`, macOS's
  `RENAME_SWAP`), or moves the old file aside in one step, and checks what it displaced: a file changed since is kept
  as a conflict copy, or put back.
- **Note what it saw.** After writing a file, the mirror read the file's size and time from the path. A save made just
  after the write was then taken for the mirror's own, and never sent. Now it notes the time of the file it wrote,
  before it's in place; and when it adopts a file on first link, the time from before it read the file.
- **A merge keeps its base.** When the engine merged an edit with changes it already had, and the file changed again
  before the merge could be written to it, the mirror still recorded the merge as the file's base. The other device's
  changes never reached this disk, and the next edit, merged from that base, undid them. Now the mirror keeps the base
  the file started from, and the next round merges from there.
- **A written merge stays pending.** A merge the mirror wrote to disk was marked as synced before any sync had carried
  it. When a delete from another device reached the server first, the engine dropped the merge, and the mirror, seeing
  nothing pending, removed the file and the edit with it. Now a written merge stays pending, and a delete that crosses
  it leaves the file to be sent again.
- **A delete only removes what it saw**, in two places. The mirror sent a delete made on disk even when its engine
  already held a newer version from elsewhere; now it writes that version back instead. And the engine let a delete
  win over an edit the server had received before it, from a device that never saw the edit; now the edit wins,
  for a file and for a folder holding it.

Here is the shortest run that lost a write with the fourth fix turned off. A person on A writes the file (v1), A's
mirror sends it, and the person deletes it. Meanwhile a person on B edits B's copy (v2). B's engine takes v1, merges it
with B's edit (v3), and the mirror writes the merge to disk. When B syncs, A's delete is already on the server, so the
engine drops the merge; the mirror, seeing nothing pending, removes the file, and v2 is gone:

<!-- generated: sync-folder-lost-merge -->
```mermaid
sequenceDiagram
    participant PA as Person on A
    participant A as Mirror on A
    participant S as Server
    participant B as Mirror on B
    participant PB as Person on B
    PA ->> A: writes v1
    A ->> A: Read: core v1, pending
    PA ->> A: deletes the file
    A ->> S: Sync: server v1
    A ->> A: Pull: not pending
    A ->> A: Idle: core nothing, untracked
    PB ->> B: writes v2
    B ->> B: Sync: core v1
    A ->> S: Sync: server nothing
    B ->> B: Read: core v3
    B ->> B: Write: disk v3
    B ->> S: Sync: core nothing, server nothing
    B ->> B: Pull: untracked
    B ->> B: Remove: disk nothing
    Note over PA,PB: lost: v2
```
<!-- end generated -->

### What the model leaves out

One file, two devices and three changes keep the run count small (tens of thousands of states, about a second). Some
things are outside it: folders, renames, the delete guard's approval, and filesystems whose timestamps are too coarse
to tell two saves apart. The mirror and the engine apply the delete rule to folders too (a folder deleted on one device
while a file in it is edited on another keeps the folder and the edit, where the engine Fleetlayer's sync is forked
from let the delete win), and to deletes approved after the guard paused them, but the model doesn't check those. A save made through a file the editor still holds
open, after the mirror has swapped it out, lands in the conflict copy rather than at the path. And the delete rule
errs on the side of keeping: a file deleted just after a merge the mirror couldn't write to it comes back once, since
the merge never reached the disk the delete was made on; deleting it again removes it.

## Leases: a lock that ran out can't finish its write

**How it works.** A holder asks for the lock, is told it holds it along with a fencing number, writes with that
number, and releases it. The lock can run out at any moment without the holder knowing, which is why the write
carries the number: the thing the lock guards refuses a number older than the newest it has seen.

<!-- generated: leases-states -->
```mermaid
stateDiagram-v2
    state "hasn't asked" as Idle
    state "waiting for the lock" as Asked
    state "holds the lock (it may have run out)" as Holding
    state "wrote, or stopped" as Wrote
    state "done" as Done
    Asked --> Holding: told it holds it, with a fencing number
    Holding --> Wrote: writes, with its number
    Idle --> Asked: asks for the lock
    Wrote --> Done: releases it
    [*] --> Idle
```
<!-- end generated -->

A lease of a kind with one slot is a lock, and a lock can end without its holder knowing: its machine slept past the
TTL, a step ran longer than the idle limit, or its process looked gone. Each lease gets a fencing number when it
starts ([Leases](plugins/leases.md#fencing-numbers-a-lock-that-ran-out-cant-finish-its-write)), so a write from a
holder whose lock ended can be refused. The model (`crates/fleetlayer-models/src/leases.rs`) has two holders that each
take the lock once, write the thing it guards and release it. Between any two of their steps the lock may run out, the
authority's save may fail (it logs the failure and goes on), the authority may restart from its state file or from
nothing, and the clock may move on.

The rule it checks: **no write from a lease that ended lands after the next holder's write.** It holds when the thing
written stores the highest fencing number it has seen and refuses a write carrying a lower one. It doesn't hold when
the holder only runs `fleetlayer lease check` before writing: the check passes, the holder pauses, its lock runs out,
the next holder writes, and the first write lands after it. The shortest such run:

<!-- generated: leases-check-only -->
```mermaid
sequenceDiagram
    participant A as Holder A
    participant L as Leases
    participant T as The thing written
    participant B as Holder B
    A ->> L: acquire
    B ->> L: acquire
    Note over L: starts A's lease, fencing number 1
    L -->> A: held, fencing number 1
    A ->> L: lease check: holds
    Note over L: A's lease runs out (A is paused)
    Note over L: starts B's lease, fencing number 2
    L -->> B: held, fencing number 2
    B ->> L: lease check: holds
    B ->> T: write with 2
    A ->> T: write with 1
    Note over A,B: an ended lease's write landed after the next holder's
```
<!-- end generated -->

So a check before the write narrows the window and the stored number closes it, as the Leases page says.

The numbers themselves rise as long as a restart that loses some of the authority's state (a save that failed, a lost
state file) comes after the clock has passed the numbers given before it: each number is at least the time in
milliseconds, so a restart that takes longer than a millisecond for each lease started just before it is enough. With
a clock that may lag behind, the checker finds a restart that gives a number again, and a stale write that a stored
number can't refuse.

The model leaves out kinds with several slots, queues with priorities and pools, payloads, and approvals: none of
them changes who holds a lock or which number it carries.

## Connected fleets: a peer's key history only grows

**How it works.** Each handshake, or live link, reads the peer's pinned key history when it starts, checks every card
the peer presents against it, and keeps a card only if it still extends what's pinned at that moment, not only what
was pinned when it started.

<!-- generated: peer-link-states -->
```mermaid
stateDiagram-v2
    state "no handshake or link" as Closed
    state "handshake or link up" as Open
    state "card checked, not yet kept" as Checked
    Checked --> Closed: kept if it still extends what's pinned now; refused otherwise, ending the link
    Checked --> Open: kept if it still extends what's pinned now; refused otherwise, ending the link
    Closed --> Open: a handshake starts and reads the peer's pinned history
    Open --> Checked: a card arrives and is checked against it; one that doesn't extend it ends the link
    Open --> Closed: a card arrives and is checked against it; one that doesn't extend it ends the link / ends
    [*] --> Closed
```
<!-- end generated -->

A control plane connected to another ([Connected fleets](connected-fleets.md)) pins that peer's key history, and takes a card
from it only if the card's history extends the pinned one. That's what stops someone holding one of the peer's old
keys from presenting a history of their own (a fork) once the real one has moved past that key. Cards arrive in a
handshake and over a live link when the peer refreshes its card. Each is checked against the peer's row as read when
the handshake or the link started, and kept once the link's proof passes. The model
(`crates/fleetlayer-models/src/peer_link.rs`) has two links (two handshakes can run at once, and a link lives an
hour), a pinned history, and four cards the peer, or whoever holds its first key, can present: the genuine history
`A, B` and a fork `A, C, D`.

The rule it checks: **the pinned history only ever grows**, each one extending the last. The link kept a card whose
history was simply longer than the pinned one, and the checker found a fork pinned on a single link, with no second
handshake needed: the link checks each refreshed card against the history it read when it started, not the one
pinned since.

<!-- generated: peer-link-fork -->
```mermaid
sequenceDiagram
    participant P as The peer, or a holder of its old key
    participant L as This control plane's link
    participant R as The peer's row
    L ->> R: link 1 reads the pinned history [A]
    P ->> L: card [A, B] on link 1: extends [A], checks out
    L ->> R: link 1 pins [A, B]
    P ->> L: card [A, C, D] on link 1: extends [A], checks out
    L ->> R: link 1 pins [A, C, D]
    Note over P,R: a fork replaced the pinned history
```
<!-- end generated -->

Now the link checks the card against the pinned history again as it keeps it, and writes only if the row hasn't
changed in between; a card that doesn't extend the pinned history is refused and the link closes. With that, the
checker finds no fork. The model leaves out the rest of the link (the encryption, the signers' proofs, backoff and the
flap hold), which tests cover, and suspension, which closes the link and is checked again before any message is
delivered.

## Connected fleets: a message is delivered once, and the sender told the truth

**How it works.** The receiving control plane keeps a record for each federation ID. A request claims an ID nobody has
claimed and decides it. A delivered message, or one that may have been, stays recorded, so a resend is answered from
the record; a refused one is forgotten and decided afresh next time.

<!-- generated: peer-send-states -->
```mermaid
stateDiagram-v2
    state "being decided" as Pending
    state "delivered: a resend is told so" as Delivered
    state "may have been delivered: a resend is told pending" as Unsure
    Pending --> Delivered: delivered
    Pending --> Unsure: its session's answer doesn't come
    Pending --> [*]: refused: decided afresh next time
    [*] --> Pending: a request claims it
```
<!-- end generated -->

A message to a connected fleet (`peer/send`) carries a federation ID, and the receiving control plane claims the ID before it
decides, so a second request with the same ID is answered from its record instead of being delivered again. The
receiver answers each request in a task of its own, so two requests for one message can be decided at once. The model
(`crates/fleetlayer-models/src/peer_send.rs`) has a sender that may send the same text twice, requests and answers
that may be lost, a sender that stops waiting after ten seconds while the receiver may still be deciding, a receiver
that may refuse it (no pair, a limit: the same answer each time it decides that message), and a clock that passes ten
minutes.

The rules it checks: **a message is delivered at most once**, and **what the sender heard last is true** ("delivered"
only if it was, "not delivered" only if it wasn't). It found the code breaking both. The ID came from the clock's
ten-minute window, so a retry after "no answer" that crossed into the next window got a new ID and was delivered
again:

<!-- generated: peer-send-twice -->
```mermaid
sequenceDiagram
    participant S as Sending fleet
    participant R as Receiving fleet
    S ->> R: peer/send, ID 1 (send 1)
    Note over S: no answer to send 1 in time: it may still arrive
    Note over R: claims ID 1
    Note over R: delivers send 1
    Note over S: ten minutes pass
    S ->> R: peer/send, ID 2 (send 2)
    Note over R: claims ID 2
    Note over R: delivers send 2
    Note over S,R: delivered twice
```
<!-- end generated -->

And a retry that reached the receiver while the first send was still being decided was answered "not delivered",
though the first then delivered it:

<!-- generated: peer-send-misled -->
```mermaid
sequenceDiagram
    participant S as Sending fleet
    participant R as Receiving fleet
    S ->> R: peer/send, ID 1 (send 1)
    Note over S: no answer to send 1 in time: it may still arrive
    S ->> R: peer/send, ID 1 (send 2)
    Note over R: claims ID 1
    Note over R: ID 1 is already recorded
    Note over R: delivers send 1
    R -->> S: not delivered (send 2)
    Note over S,R: told not delivered, but it was
```
<!-- end generated -->

A third came later (sc-9944), once the model let the receiver's own delivery to its session time out: the receiver
answered "not delivered" and forgot the ID, though the session may have taken it, so a resend could be delivered
again (the target's node also dedupes by the ID for ten minutes, so it took that record being gone too):

<!-- generated: peer-send-unsure -->
```mermaid
sequenceDiagram
    participant S as Sending fleet
    participant R as Receiving fleet
    S ->> R: peer/send, ID 1 (send 1)
    Note over S: no answer to send 1 in time: it may still arrive
    S ->> R: peer/send, ID 1 (send 2)
    Note over R: claims ID 1
    Note over R: delivers send 1, but its session's answer doesn't come in time
    Note over R: claims ID 1
    Note over R: delivers send 2
    Note over S,R: delivered twice
```
<!-- end generated -->

Now the ID is the one the text's first send took, for ten minutes; a request whose ID is still being decided is
answered "pending", which the sender reports as "it may still arrive"; and a delivery that may have gone in is kept as
such and answered "pending" too, then and to every resend. With all three, the checker finds none of these. The
receiver also delivers within what the sender still waits: the sending control plane tells it (`deadlineMs`, its wait less the
way back), so it never hands over a message after the sender has stopped waiting for the answer. The model
leaves out the message's limits and pairs (a refusal stands for them all, so not a pair added between two sends of
the same text, seconds apart) and a receiver that restarts while deciding,
which leaves the ID pending for its week and answers "pending" to every retry: whether that one arrived can't be told.

## A message to a session: it arrives once, and the sender is told the truth

**How it works.** The target's node keeps the same kind of record for each delivery ID: claimed before the handover,
then delivered, or "may have gone in" when the agent's answer didn't come or the node restarted mid-handover. Either
way a resend of it is a no-op. A certain refusal forgets it, so a resend goes in. Records last ten minutes.

<!-- generated: local-send-states -->
```mermaid
stateDiagram-v2
    state "being handed over" as Pending
    state "delivered: a resend is a no-op" as Delivered
    state "may have gone in: a resend is a no-op" as Unsure
    Pending --> Delivered: the agent took it
    Pending --> Unsure: no answer in time / the node restarts
    Pending --> [*]: refused for certain: forgotten
    [*] --> Pending: a send claims it
```
<!-- end generated -->

`crates/fleetlayer-models/src/local_send.rs` models a message to a session of the same fleet (`fleetlayer msg send`,
the MCP `msg_send` tool), through the target's node and, between nodes, the control plane. The target's node
remembers the delivery IDs it has seen and hands the message to the session's harness, which takes it, refuses it for
certain (no channel, the session has gone), or doesn't answer in time although the message went in. The sender may
stop waiting, and the target's node may restart. The agent sending may send the same text again when it didn't hear
"delivered" (a resend), or later as a new message (a second "yes").

The rules: **each message reaches the session at most once**, and **what the sender heard last of each is true**.
Every send got a new ID, so a resend after "no answer" went in twice:

<!-- generated: local-send-twice -->
```mermaid
sequenceDiagram
    participant S as Sender
    participant N as Target's node
    participant H as Session's harness
    S ->> N: "yes", ID 1 (send 1)
    N ->> H: hands over send 1
    Note over N,H: restarts, after the handover went in
    N -->> S: connection closed: it may still arrive (send 1)
    S ->> N: again, ID 2 (send 2)
    N ->> H: hands over send 2
    H -->> N: took send 2
    Note over S,H: the session got message twice
```
<!-- end generated -->

Keeping the first send's ID for every send of the same text, the obvious fix, swallows a second "yes": it's answered
"delivered", since its ID went in the first time.

<!-- generated: local-send-swallowed -->
```mermaid
sequenceDiagram
    participant S as Sender
    participant N as Target's node
    participant H as Session's harness
    S ->> N: "yes", ID 1 (send 1)
    N ->> H: hands over send 1
    H -->> N: took send 1
    N -->> S: delivered (send 1)
    S ->> N: "yes", a new message, ID 1 (send 2)
    Note over N: ID 1 was seen already
    N -->> S: delivered (send 2)
    Note over S,H: told the second message was delivered, but it wasn't
```
<!-- end generated -->

Five more ways it broke the second rule or the first:

- **An ID recorded before trying.** A resend after a certain "not delivered" (the harness had no channel) was
  answered "already delivered", though nothing had gone in.
- **A timeout that read as failed.** A harness that took the message but answered late made the sender hear an
  error, which reads as "not delivered".
- **IDs forgotten in a restart.** The node kept them in memory, so a resend after a restart went in again.
- **A refused resend that read as "not delivered".** After "it may still arrive", a resend refused on the way told
  the sender "not delivered", and its next send, with a new ID, delivered the message again.
- **A send that outlived its sender.** A hop could wait longer than the one before it: the control plane gave the
  target's node 8 seconds, while that node waited up to 15 for a session coming back in its tab, and the sending node
  waited up to 45 for the link through a control plane restart. A send the sender had given up on could arrive after
  the resend's answer:

<!-- generated: local-send-outlived -->
```mermaid
sequenceDiagram
    participant S as Sender
    participant N as Target's node
    participant H as Session's harness
    S ->> N: "yes", ID 1 (send 1)
    Note over S: stops waiting for send 1: it may still arrive
    S ->> N: again, ID 1 (send 2)
    Note over S: stops waiting for send 2: it may still arrive
    S ->> N: again, ID 1 (send 3)
    N ->> H: hands over send 3
    H -->> N: refused send 3: nothing went in
    N ->> H: hands over send 1
    N -->> S: not delivered (send 3)
    Note over N,H: restarts, after the handover went in
    Note over S,H: told message wasn't delivered, but it was
```
<!-- end generated -->

Now:

- **Stable IDs, while it's open.** A session's resend of the same text to the same session keeps its delivery ID
  only while what it last heard was "it may still arrive", for up to ten minutes. After "delivered" or a certain "not
  delivered", the same text is a new message with a new ID. A plugin's or a script's sends get a new one each time.
- **Claimed IDs.** The target's node claims an ID before handing the message over, and forgets it only when the
  handover failed for certain. A resend of one that may have arrived is answered "it may still arrive".
- **IDs kept.** They live in `delivery-ids.json` in the node's state directory; one whose handover a restart cut short
  counts as "may have arrived".
- **Deadlines.** Each send carries how long its sender still waits (`deadlineMs` on `link/send` and `link/deliver`).
  Every hop answers within it, and a message whose sender has stopped waiting is never handed over.
- **Honest timeouts.** A timeout tells the sender the message may still arrive.
- **A refused resend stays open.** A resend refused on the way, before the target's node looked at its ID (the
  session paused, the link down, too little time left), still says the message may arrive, since the send before it
  may have. It keeps its ID, so the next resend can't deliver it a second time. The node also looks an ID up before
  anything else that could refuse it.

With all six, the checker finds neither break.

A first prompt the node retries for a minute keeps one ID across its tries. Codex's channel no longer starts a turn
after a steer that got no answer, and no longer has the node type into a question Codex is asking.

The model leaves out:
- held messages (a session paused for usage) and handoffs, which have models of their own;
- what an agent does with a message once its harness has it: "delivered" means it's in the agent's input;
- time on the wire. A deadline is relative, so a request that waits in a backed-up link spends time no hop counts,
  beyond the second each hop keeps back for the answer's way back;
- IDs expiring after ten minutes, or sooner when a node has seen more than 512 since. A resend later than that is a
  new message;
- two sends of the same text at once. The second finds the first's ID being handed over and hears "it may still
  arrive";
- messages to a connected fleet's sessions (`<tab>@<node>@<fleet>`), which don't carry the sender's deadline yet.

A restart in the middle of a handover is modelled both ways: the message went in, or it didn't.

A harness plugin must say "not delivered" only when nothing went in: an error after the message was written (a closed
socket, an answer that doesn't read, a timeout) is "it may have arrived".

## Messages held for a paused session: none lost, none twice, in order

**How it works.** While a session is paused, each message to it is held on the node's disk. When it carries on, the
oldest is handed over and only then taken off the disk, so a restart in between hands it over again, a no-op by its
delivery ID. One that can't be handed over is dropped, and its sender told.

<!-- generated: usage-holds-states -->
```mermaid
stateDiagram-v2
    state "held on disk" as Held
    state "being handed over" as Handing
    state "delivered" as Delivered
    state "dropped, and reported" as Reported
    Handing --> Delivered: taken off the disk
    Handing --> Held: the node restarts
    Held --> Handing: handed over, oldest first
    Held --> Reported: can't be handed over
    [*] --> Delivered: sent
    [*] --> Held: sent
```
<!-- end generated -->

`crates/fleetlayer-models/src/usage_holds.rs` models the messages a node holds for a session paused for usage
(`hold.rs`, and `release` in `deliver.rs`). The control plane pauses the session and later lets it carry on; while
it's paused, every message to it is held on the node's disk; when it carries on, the node hands it what was held,
oldest first. A handover can fail for certain (the session went away mid-release), and the node may crash at any
point. The delivery IDs it has seen are on disk (see the section above), so nothing handed over already goes in again.

The rules: **each message reaches the session at most once**, **each is delivered or its loss is reported**
(`usage.dropped`), **the session gets its messages in the order they were sent**, and **nothing a sender sends reaches
the session while it's paused**: only the control plane's own notices do. Four ways it broke them:

- **A release taken into memory.** Carrying on took the whole list off the disk before handing any of it over, so a
  crash in between lost them all, and nobody was told:

<!-- generated: usage-holds-in-memory -->
```mermaid
sequenceDiagram
    participant S as Sender
    participant N as Node
    participant A as Paused session
    S ->> A: message 1 goes in at once
    S ->> A: message 2 goes in at once
    Note over N,A: the session is paused for usage
    S ->> N: message 3, held
    Note over N,A: the session carries on: its held messages are released
    Note over N: crashes and starts again
    Note over S,A: message 3 was lost, and nobody was told
```
<!-- end generated -->

- **A new message overtook the held ones.** One sent while the release was still handing over went in at once:

<!-- generated: usage-holds-overtaken -->
```mermaid
sequenceDiagram
    participant S as Sender
    participant N as Node
    participant A as Paused session
    Note over N,A: the session is paused for usage
    S ->> N: message 1, held
    Note over N,A: the session carries on: its held messages are released
    S ->> A: message 2 goes in at once
    N ->> A: message 1 (held)
    Note over S,A: the session got a newer message before an older one
```
<!-- end generated -->

- **A failed handover only logged.** A held message the session couldn't take was written to the node's log and
  forgotten.

- **A sender named a usage subkind.** The node let a delivery past the hold when its subkind started with `usage.`,
  as the control plane's notices do. But a sender chooses its message's subkind: a session on another node, a service
  token, or an event's kind, which is how the usage channel's own events reached a paused session that subscribed to
  them:

<!-- generated: usage-holds-subkind -->
```mermaid
sequenceDiagram
    participant S as Sender
    participant N as Node
    participant A as Paused session
    Note over N,A: the session is paused for usage
    S ->> A: message 1, sent as usage.paused, goes in past the hold
    Note over S,A: a paused session got a sender's message, and spends usage on it
```
<!-- end generated -->

Now a release drains the list on disk: each message is taken off only after it's handed over, and the next pause list
after a restart resumes a release that was cut short. A message sent meanwhile is held behind the others (its sender
hears it's held, for a moment), and a handover that fails for certain is reported as `usage.dropped` with the reason
`failed`. Only a delivery carrying the usage-notice mark passes a hold, and only the control plane's notices to a
paused session carry it (`usageNotice` on the delivery); a sender that names a `usage.` subkind is refused. With all
four, the checker finds no break.

Four more things the code does that the model leaves out:
- **It waits for the session.** A node that just restarted lists its sessions after it links, so a release waits up
  to two minutes for its session before taking it for one that ended.
- **It marks the message being handed over** on disk. The delivery IDs are kept for only ten minutes, so if a release
  resumes long after a restart, a message whose handover the restart cut short isn't sent again. The session is told
  instead that it may or may not have reached it. A handover a crash cut short counts as "may have arrived" either
  way.
- **The cap never drops the message being handed over,** and a drop at the cap during a release is reported when the
  release ends.
- **A release whose task dies is started again,** a few times. After that the session stops waiting behind its held
  messages, which stay for the next pause list.

The model also leaves out the repeat keys that replace older held messages, and the control plane's usage notices,
which get past a hold on purpose. Reports of dropped messages wait in the node's memory until the link takes them, so
a crash can lose a report, though never the messages it describes.

## Switching a session's agent: one session in the tab, and it can read its note

**How it works.** A switch waits for the session to be idle, closes it, and hands its work to a new session in the
same tab. Then it acts on what it heard: started, didn't start (it resumes the old session), or nothing certain, which
includes a restart of its node. Then it looks in the tab once no start can still come, and resumes the old session only
if no new one runs there.

<!-- generated: handoff-switch-states -->
```mermaid
stateDiagram-v2
    state "waiting for the session to be idle" as Asked
    state "old session closed" as Closed
    state "handoff sent" as Sent
    state "heard: started" as Started
    state "heard: didn't start" as Failed
    state "doesn't know" as Unsure
    state "switched" as Switched
    state "old session resumed" as Resumed
    state "old session left running" as Untouched
    Asked --> Closed: the old session closes
    Asked --> Untouched: the node restarts
    Closed --> Sent: the handoff is sent
    Closed --> Unsure: the node restarts
    Failed --> Resumed: acts on what it heard
    Failed --> Unsure: the node restarts
    Sent --> Failed: the control plane answers
    Sent --> Started: the control plane answers
    Sent --> Unsure: no answer in time / the node restarts
    Started --> Switched: acts on what it heard
    Started --> Unsure: the node restarts
    Unsure --> Resumed: acts on what it heard
    Unsure --> Switched: acts on what it heard
    [*] --> Asked
```
<!-- end generated -->

`crates/fleetlayer-models/src/handoff_switch.rs` models `fleetlayer session switch` (`switch.rs` on the node, the
handoff in the control plane's `handoffs.rs`). The node closes the old session and asks the control plane to hand its
work to a new session in the same tab. The control plane keeps the handoff, whose note the new session reads by the
handoff's ID, and asks the node to open the new session. That start can succeed, fail for certain, or take longer than
the control plane waits and succeed after it has given up. If the switch hears the start failed, the node resumes the
old session. The node may restart at any point, and sessions keep running in their tabs through a restart.

The rules: **never two sessions in the tab**, **a new session can always read its handoff's note**, and **once
everything settles, the work carries on in one session**. Three ways it broke them:

- **The note deleted on a timeout.** The control plane took the handoff back on any error, so a session that started
  after it stopped waiting was told to read a note that was gone:

<!-- generated: handoff-switch-note-deleted -->
```mermaid
sequenceDiagram
    participant N as Node
    participant C as Control plane
    participant T as The tab
    N ->> T: closes the old session
    N ->> C: hand its work to a new session (the note kept)
    C ->> T: open the new session
    Note over T: the new session opens
    C -->> N: no answer in time (the note deleted)
    Note over C,T: the new session can't read its handoff note
```
<!-- end generated -->

- **The old session resumed beside the new one.** The switch resumed the old session on any error, a timeout
  included:

<!-- generated: handoff-switch-two-in-tab -->
```mermaid
sequenceDiagram
    participant N as Node
    participant C as Control plane
    participant T as The tab
    N ->> T: closes the old session
    N ->> C: hand its work to a new session (the note kept)
    C ->> T: open the new session
    Note over T: the new session opens
    C -->> N: no answer in time
    N ->> T: resumes the old session
    Note over N,T: two sessions in the tab
```
<!-- end generated -->

- **A switch forgotten in a restart.** The switch lived only in the node's memory, so a restart after the close left
  the tab empty:

<!-- generated: handoff-switch-forgotten -->
```mermaid
sequenceDiagram
    participant N as Node
    participant C as Control plane
    participant T as The tab
    N ->> T: closes the old session
    Note over N: restarts
    Note over N,T: no session carries on the work
```
<!-- end generated -->

Now the control plane takes a handoff back only when its start certainly didn't happen (refused, not there, not
allowed; a session that opened and waits at its startup screen isn't one). A switch whose answer doesn't say first
waits out any start that may still come: three minutes from sending the handoff (the control plane waits 160 seconds
for a start), and for as long as a start of the tab runs on the node, since a start holds its tab from its checks until
its session is listed. It has switched if a new session then runs in the tab, in the same session manager, and it's settled too if the old
session runs again; otherwise it resumes the old one, and if that's refused (something has just started there) it
looks again, three times in all. The
switch is kept in `switches.json` from just before the close until it's settled. A node that restarts waits for the
tab's session manager to list its sessions, leaves the old session alone if it was never closed, and otherwise settles
the switch the same way, since the control plane may still ask for the start over the new link. With all three, the
checker finds no break.

What the code does that the model leaves out, or can't promise (the model's close is instant and its resume always
works):
- **A close that didn't answer** may have closed the session all the same: the switch goes on if the session stops
  running within a minute. A session still running a minute after its close stops the switch, and the session is told.
  After a restart, a session still running a minute on is taken for one the switch never closed.
- **One switch per session at a time.** A second is refused while the first runs, and a restart's leftover entry
  leaves a switch running in the new process alone.
- **Time is what bounds a start in flight.** The model's "the ask never arrives" stands for the control plane's own
  wait running out. A session manager that opens the tab more than a minute after the node's start of it gave up can
  still put a second session beside a resumed one.
- **A switch that can't settle** (the resume keeps failing) tries again every five minutes, and meanwhile the node
  reports the tab as a problem in its heartbeat, so the fleet's monitoring hears of it. It stays in `switches.json`
  across restarts.
- **Which answers are certain** is one list (`RpcError::certainly_not_started`) that the node and the control plane
  both use, and a refusal keeps its mark through a node that seals tab names.

## Questions: one answer wins, and the session gets it once

**How it works.** An agent asks its person something with `fleetlayer ask` and carries on
([Questions](plugins/questions.md)). The questions plugin on the asking session's node keeps the question: open, then
answered, withdrawn by its agent, dismissed by a person or replaced by a new version. A question outlives its session
(an ended session's answer resumes it), so nothing else ends one. People answer from any of their devices, each showing the version it
last loaded, and the control plane may pass the same answer on twice. The plugin takes the first answer to the open
version, writes it to `questions.json` before it tells the device "taken", and sends it to the session with the
question's ID as its delivery ID, so the node hands it over once.

<!-- generated: questions-states -->
```mermaid
stateDiagram-v2
    state "open" as Open
    state "answered, not sent yet" as Answered
    state "answered and sent" as Sent
    state "withdrawn" as Withdrawn
    state "dismissed, the agent told" as Dismissed
    Answered --> Sent: sent to the session, its ID the delivery ID
    Open --> Answered: the first answer to the open version, written to disk
    Open --> Dismissed: a person dismisses it, written to disk
    Open --> Withdrawn: the agent withdraws it
    Sent --> Answered: the plugin restarts
    [*] --> Open
```
<!-- end generated -->

  left: None
 right: Some("stateDiagram-v2\n    state \"open\" as Open\n    state \"answered, not sent yet\" as Answered\n    state \"answered and sent\" as Sent\n    state \"withdrawn\" as Withdrawn\n    Answered --> Sent: sent to the session, its ID the delivery ID\n    Open --> Answered: the first answer to the open version, written to disk\n    Open --> Withdrawn: the agent withdraws it\n    Sent --> Answered: the plugin restarts\n    [*] --> Open")
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace

**The model** (`crates/fleetlayer-models/src/questions.rs`) has one question, two devices, an agent that may replace
the question once or withdraw it, and a plugin that may restart once, keeping only what it wrote to disk. The rules:
**at most one device is told its answer was taken**, **a question a device was told it answered never opens again**,
**an answer is taken only for the version it answers**, and **the session receives the answer at most once**. Each of
the three checks is needed:

- **Without the version check**, an answer to a replaced question is taken:

<!-- generated: questions-any-version -->
```mermaid
sequenceDiagram
    participant A as Agent
    participant P as Questions plugin
    participant D0 as Phone
    participant D1 as Laptop
    A ->> P: replaces the question (version 2)
    D0 ->> P: answers version 1: taken
```
<!-- end generated -->

- **Without the write first**, a restart lets a second device's answer in:

<!-- generated: questions-unwritten -->
```mermaid
sequenceDiagram
    participant A as Agent
    participant P as Questions plugin
    participant D0 as Phone
    participant D1 as Laptop
    D0 ->> P: answers version 1: taken
    Note over P: restarts, with what's on disk
    D1 ->> P: answers version 1: taken
```
<!-- end generated -->

- **Without the question's ID as the delivery ID**, the session can get the answer twice:

<!-- generated: questions-no-id -->
```mermaid
sequenceDiagram
    participant A as Agent
    participant P as Questions plugin
    participant D0 as Phone
    participant D1 as Laptop
    D0 ->> P: answers version 1: taken
    P ->> A: the answer, as a message
    Note over P: restarts, with what's on disk
    P ->> A: the answer, as a message
```
<!-- end generated -->

The model leaves out a question's several parts, who may answer it (`to`), and the notifications
that tell people it's waiting.

## Sealed names: the control plane never reads a session's name

**How it works.** With names sealed ([Envelopes](envelopes.md#sealed-session-names)), nodes name sessions to the
control plane by their session IDs, and only to each other by their tabs. A node learns from the control plane's welcome that
names are sealed, and seals from then on. It shows other nodes' sessions by names it opens from their sealed directory
entries. It sends a message to a session on another node with an address only that node can open. The control plane passes
all of these on without reading them, so it could still try to misuse them: pass on an old entry again, put a name of
its own beside a session, deliver a message to another session, or deliver it twice. Three models check that it
can't, one per part.

### On the wire: a control plane that seals never receives a clear name

A request works out the name it sends (a session's tab, or its ID once the node seals), then waits for the link if
it's down. A control plane can be restarted with sealing switched on while the link is down, so a name worked out before the
node knew could reach a control plane that seals. The node's link counts the times the node began sealing (the welcome
raises the count before the new link is published), and a request is refused, to be asked again sealed, if the count
changed after it was checked. The model (`crates/fleetlayer-models/src/sealed_wire.rs`) has one node, two of its
requests and its session reports, a control plane that may restart once with sealing on, and a link that may also drop.
The rule: **a control plane that seals never receives a clear name**. A node that seals on its own (`names: {sealed: true}`)
never sends one at all.

<!-- generated: sealed-wire-states -->
```mermaid
stateDiagram-v2
    state "not asked" as Idle
    state "named by its tab (sealing not heard of)" as NamedClear
    state "named by its session ID" as NamedSealed
    state "waiting for the link, named by its tab" as WaitingClear
    state "waiting for the link, named by its ID" as WaitingSealed
    state "sent or refused" as Done
    Idle --> NamedClear: works out its name
    Idle --> NamedSealed: works out its name
    NamedClear --> WaitingClear: asks for the link, noting the sealing count
    NamedSealed --> WaitingSealed: asks for the link, noting the sealing count
    WaitingClear --> Done: sent, or refused if the node began sealing since
    WaitingSealed --> Done: sent, or refused if the node began sealing since
    [*] --> Idle
```
<!-- end generated -->

Without the count, the model finds a request that waited out the restart and went under its tab (sc-10036, fixed).
With the count taken when a request starts waiting, as first built, it still found one. The request works out its name
while the link is down, the link comes back sealed before the request asks for it, and the request takes the new count:

<!-- generated: sealed-wire-gap -->
```mermaid
sequenceDiagram
    participant N as Node
    participant P as Control plane
    Note over P: restarts, sealing names: the link drops
    Note over N: request 0 names a session by its tab, count 0
    P ->> N: welcome: names are sealed (the node begins sealing, count goes up)
    Note over N: request 0 finds the link up, count 1
    N ->> P: request 0, naming a session by its tab
```
<!-- end generated -->

Now the count is taken where the name is worked out (sc-10145), for a task the request hands the name to as well, and
with that the checker finds no clear name reaching a control plane that seals.

### The directory: a reader shows only names the session's node sealed

Each node puts its sessions' names in its reports as entries sealed to the nodes it trusts, with a sequence number
that only grows. A reader believes an entry only from the node it names, keeps the highest sequence it has opened for
each session, and drops every name the control plane puts beside a session in the clear. The model
(`crates/fleetlayer-models/src/sealed_directory.rs`) has one session, renamed once. Another node can seal an entry
naming that session, and the control plane answers the reader with any entry it has seen, a name of its own, or nothing. The
rules: **a reader shows only a name the session's node sealed for it**, and **never an older name after a newer one**.
Each check is needed: without any one of them, the model finds a run that breaks a rule.

<!-- generated: sealed-directory-states -->
```mermaid
stateDiagram-v2
    state "no name" as Nothing
    state "the session's first name" as First
    state "its new name" as Second
    First --> Second: an entry from the session's node, no older than one opened
    Nothing --> First: an entry from the session's node, no older than one opened
    Nothing --> Second: an entry from the session's node, no older than one opened
    [*] --> Nothing
```
<!-- end generated -->

The sequences a reader has opened are kept in memory only, so after it restarts the control plane can show it a session's
older name until a newer entry comes (as documented). It's still a name the session once had, sealed by its node:

<!-- generated: sealed-directory-restart -->
```mermaid
sequenceDiagram
    participant B as The session's node
    participant P as Control plane
    participant C as Reader
    B ->> P: entry 1: the first name, sealed
    Note over B: the session is renamed
    B ->> P: entry 2: the new name, sealed
    P ->> C: entry 2: shows the new name
    Note over C: restarts, forgetting what it opened
    P ->> C: entry 1: shows the first name
```
<!-- end generated -->

The same happens once a reader has seen more than 20,000 sessions and starts its memory again. A node's own sequence
is in memory too: after the node restarts, its sequence starts again from its clock. If the clock stepped back past
its last sequence, readers refuse its renamed sessions' new entries, and keep showing the older names, until the
clock catches up.

### The sealed address: a message reaches the session it names, once

The address carries the target's tab, the sending session and the message's delivery ID, sealed to the target node.
The target node refuses an address over ten minutes old. It checks the address was sealed for this sending session and
this delivery ID, and that it names the session the control plane delivered to. Then it hands the message over once per
delivery ID, as it does every delivery. The model (`crates/fleetlayer-models/src/sealed_address.rs`) has two sessions,
one of which may take the other's name, and one sealed message. The control plane delivers it to either session, under either
delivery ID, as often as it likes; it can also send deliveries of its own. The rules: **a sealed message reaches only
the session it names**, and **at most once**.

<!-- generated: sealed-address-states -->
```mermaid
stateDiagram-v2
    state "fresh, not delivered" as Fresh
    state "delivered: its ID remembered" as Delivered
    state "over ten minutes old" as Stale
    Delivered --> Stale: ten minutes old: refused from now on
    Fresh --> Delivered: delivered to the session it names, as the message it was sealed for
    Fresh --> Stale: ten minutes old: refused from now on
    [*] --> Fresh
```
<!-- end generated -->

It found that the node forgot a delivery ID sooner than the address stopped working, in two ways. It remembered at most
512 IDs, and a control plane picks the IDs of the deliveries it starts itself. It remembered each for ten minutes from its
claim by its own clock, while the address's age counts from the sealer's clock, which may be up to a minute ahead. So
a control plane that sent enough deliveries of its own, or waited out that minute, could deliver a sealed message twice:

<!-- generated: sealed-address-replay -->
```mermaid
sequenceDiagram
    participant P as Control plane
    participant N as Target node
    P ->> N: the sealed message, to session 0: delivered
    P ->> N: deliveries of its own: the message's ID is pushed out
    P ->> N: the sealed message, to session 0: delivered
```
<!-- end generated -->

Now the node keeps each sealed message's delivery ID until its address can't be fresh any more, on disk, and never
pushes one out early (sc-10148); past 4,096 at once it refuses a new one. With that, the checker finds no message
delivered twice.

### What they leave out

Re-keying (a node's sealing key replaced, and a sender refusing an older binding) and sealed starts aren't modelled.
Nor is what the control plane can learn from what it still sees in the clear: session IDs, timing, and a start's folder
(sc-10058).

## Rules for single sessions: the node checks what the control plane can't read

**How it works.** With names sealed, a rule such as `only: [{who: worker@build, can: message, to: [review@home]}]` is
split ([Envelopes](envelopes.md#rules-for-single-sessions)): the control plane checks its nodes, and the node a message
goes to, which opens both sessions' tabs from the sealed address, checks the rest against the policy an admin signed. That
the two halves add up to the policy's own answer is a property of the rules, not of timing, so a test checks it every
way for small policies, with the real code on both sides (`crates/fleetlayer-control/src/session_rules_tests.rs`).
What can go wrong with timing is which rules the node checks against: the control plane passes the tenant's signed policy on
with each message, and a control plane that doesn't follow the rules can attach an older version it kept, or none.

So the node keeps the newest rules it has seen, on disk, refuses older ones, decides a message that comes with none by
the rules it keeps, and checks one message at a time. The model (`crates/fleetlayer-models/src/session_rules.rs`) has a
session A on one node and B on the target node. Version 1 of the rules, kept by the node from the start, lets B message
nobody but to reply, and an admin may sign version 2, which also refuses A messaging B. The control plane sends A's message or
B's, with either version it holds or none, up to three messages and two at once, and the node may restart once. The
rules: **a node never delivers a message the newest rules it has seen refuse**, and **a session answers past its `only`
list only a message it took**. Each check is needed: without any one of them, the model finds a run that breaks a rule.

<!-- generated: session-rules-states -->
```mermaid
stateDiagram-v2
    state "version 1" as First
    state "version 2, which refuses A's message" as Second
    First --> Second: a message comes with newer rules, signed by an admin
    [*] --> First
```
<!-- end generated -->

Without refusing older rules, a control plane holding both versions sends one message with each, and the node goes back to the
first:

<!-- generated: session-rules-older -->
```mermaid
sequenceDiagram
    participant D as Admin
    participant P as Control plane
    participant N as B's node
    D ->> P: version 2, signed: A may not message B
    P ->> N: A's message to B, with version 1
    P ->> N: A's message to B, with version 2
    Note over N: A's message to B: refused, keeps version 2
    Note over N: A's message to B: delivered, keeps version 1
```
<!-- end generated -->

Without the node taking one message at a time, two messages read the rules it keeps before either writes, and the one
that came with none is decided by rules already replaced:

<!-- generated: session-rules-race -->
```mermaid
sequenceDiagram
    participant D as Admin
    participant P as Control plane
    participant N as B's node
    D ->> P: version 2, signed: A may not message B
    P ->> N: A's message to B, with no rules
    P ->> N: A's message to B, with version 2
    Note over N: reads the rules it keeps (version 1) for A's message to B
    Note over N: reads the rules it keeps (version 1) for A's message to B
    Note over N: A's message to B: refused, keeps version 2
    Note over N: A's message to B: delivered
```
<!-- end generated -->

And with the control plane opening a reply window when it sends a message rather than when the node takes it, a message the
node hasn't taken (or then refuses) lets its target answer past its `only` list:

<!-- generated: session-rules-window -->
```mermaid
sequenceDiagram
    participant D as Admin
    participant P as Control plane
    participant N as B's node
    P ->> N: A's message to B, with no rules (opens B's reply window)
    P ->> N: B's message to A, with version 1, a reply
    Note over N: B's message to A: delivered
```
<!-- end generated -->

**What it leaves out.** A control plane that lies about `reply` or `needsAllow`, which the node takes on trust (the envelopes
page says what that means), and a control plane that never passes newer rules on to a node that hasn't seen them. Two tenants,
the signature itself (checked by tests), and `until:`.

## Browser keys: a key that can't sign in shows nothing more

**How it works.** A view-only dashboard can sign a person in with their browser's own key
([Browser keys](browser-keys.md)). The dashboard asks the control plane for a challenge, which can be used once and lasts a
minute. The browser signs it, and the control plane takes the challenge, checks that the key is still usable (not
revoked, and used within 90 days), checks the signature and marks the key used. While the person looks, the dashboard
asks the control plane at most once a minute whether the key can still sign in, and keeps the answer for that minute.
A "no" ends the key's sessions. A key is revoked by an admin, by its owner, when its person is removed or signs out
everywhere, and by a sweep that revokes keys unused for 90 days: it reads which keys are idle, then revokes each.

A tab's sign-in, drawn from every state the model reaches:

<!-- generated: browser-keys-states -->
```mermaid
stateDiagram-v2
    state "signed out" as Out
    state "challenge signed" as Signed
    state "challenge taken" as Taken
    state "key usable, signature good" as Verified
    state "answering: signed in" as Yes
    state "answering: refused" as No
    state "signed in, looking" as In
    In --> Out: 12 hours pass, or sign-out / a cached no / a no from the control plane
    No --> Out: the dashboard hears the answer
    Out --> Signed: a signed challenge is sent again / the browser signs a fresh challenge
    Signed --> No: the challenge is taken, or found used
    Signed --> Taken: the challenge is taken, or found used
    Taken --> No: the key is checked: active, used within 90 days
    Taken --> Verified: the key is checked: active, used within 90 days
    Verified --> Yes: the key is marked used
    Yes --> In: the dashboard hears the answer
    [*] --> Out
```
<!-- end generated -->

**The model** (`crates/fleetlayer-models/src/browser_keys.rs`) has one key, two browser tabs, two challenges and up to
three questions, two of them on their way at once. Each database statement is one step. Requests and answers between
the dashboard and the control plane can take as long as they like. Between any two steps, the key can go 90 days
unused, a person can revoke it, the sweep can run, and someone can send a signed challenge again.

**The rules:** **a challenge signs in at most once**; **no page is shown on a "yes" older than a "no" the dashboard has
heard**; and **the idle sweep never revokes a key used since it read it**. A key can come back: a sign-in that found the
key usable can mark it used after it went idle, before the sweep revokes it. So a "yes" asked after a "no" is honest,
and the rule is about old answers, not about every page after a "no".

### What it found

- **The sweep revoked a key used a moment ago.** The sweep read a key as idle, and then revoked it whatever happened in
  between. A sign-in that had found the key usable and marked it used in that gap lost it all the same. Now the sweep's
  revoke checks in the same statement that the key is still idle.

<!-- generated: browser-keys-swept -->
```mermaid
sequenceDiagram
    participant B as Browser tabs
    participant D as Dashboard
    participant C as Control plane
    B ->> C: tab 0 signs challenge 0
    Note over C: takes challenge 0
    Note over C: tab 0's key is usable
    Note over C: the key's 90 unused days run out
    Note over C: the sweep reads the key as idle
    Note over C: marks the key used
    Note over C: the sweep revokes it
```
<!-- end generated -->

- **An old "yes" replaced a newer "no".** The dashboard kept whichever answer arrived last. Two pages asked at once,
  and the first question's "yes" took longer than the second's "no". In the meantime a sign-in that had found the key
  usable before it stopped started a new session, and the old "yes" then let it be shown a page. Keeping the newest
  answer only by comparing with the cached one wasn't enough: once the "no" had expired from the cache, the old "yes"
  went in. Now the dashboard keeps an answer only if it was asked after every answer it has heard for the key.

<!-- generated: browser-keys-stale -->
```mermaid
sequenceDiagram
    participant B as Browser tabs
    participant D as Dashboard
    participant C as Control plane
    B ->> C: tab 0 signs challenge 0
    Note over C: takes challenge 0
    Note over C: tab 0's key is usable
    Note over C: marks the key used
    C ->> D: signed in: a session for tab 0
    D ->> C: tab 0's page asks question 0
    D ->> C: tab 0's page asks question 1
    B ->> C: tab 1 signs challenge 1
    Note over C: takes challenge 1
    Note over C: tab 1's key is usable
    Note over C: marks the key used
    Note over C: question 0: yes
    Note over C: the key's 90 unused days run out
    Note over C: question 1: no
    C ->> D: answer 1: no, sessions end
    C ->> D: signed in: a session for tab 1
    C ->> D: answer 0: yes, kept
    D ->> B: tab 1: page as answer 0 said (yes)
```
<!-- end generated -->

### What it leaves out

The model has one key and one person, so it doesn't check one person's keys against each other (the limit of ten), or
the enrolment statement's signature. Those are tested in `browser_keys_tests.rs`. Sessions end after 12 hours, which
only shortens them, so the model lets a session end at any moment. At most five challenges wait for one key, and a new
one drops the oldest: that can cost an honest browser a retry but never lets anyone in, so it isn't modelled. Sign-out
everywhere revokes the keys added before it, and an admin adding a key after it is a new decision, so it's modelled as
an ordinary revoke.
