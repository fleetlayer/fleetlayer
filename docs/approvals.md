# Approvals

Some things your agents do wait for you first. That might be a deploy, a message to a stranger, a role's admin window,
or a secret marked "ask each time". Your [access policy](access-control.md) decides which ones (its `ask:` rules).
Each request reaches you wherever you are, with everything you need to decide:

- who asks: the session and its machine;
- what it wants to do, and to what;
- the agent's own words: its reason, and the call or command it wants to run.

You answer in whichever place you see it first:

- **On your phone:** under Needs you in the Fleetlayer app, beside the questions and steps your agents left you.
  Approve with Face ID, or Deny. The box under the request writes to the agent that asked without deciding, to tell it
  what to do instead.
- **On your Mac:** a window opens with the request, ready for your fingerprint. Touch to approve ("Touch ID to
  approve"), or press Deny.
- **In the dashboard:** Needs you, from any browser you're signed in on.

The first answer wins, and the others close. Every request and every answer goes into the audit log.

While a request waits, the agent that asked is told its ID, who decides it, and where they can: Needs you in the
app, and the passkey page on a control plane with a sign-in service. When nobody who decides it has a device that can approve
yet, it's told that too, and passes it on.

A request goes to whoever owns what it's about: the person or team that owns its target, or the fleet's admins for
the fleet's own things and for what nobody owns ([Who decides a request](access-control.md#who-decides-a-request)).
Only they decide it. Others see what concerns them read-only, in the app and the dashboard ("Someone else decides"):
requests about them, and requests from the agents and machines they may read (what those agents ask shows nothing
their sessions don't). The same goes for role windows (the ones whose `asked_by` names them) and approving devices
(their own).

Some requests take more than a click: an 'ask each time' secret, or any call a tool always asks about. Only your own
Touch ID or Face ID approves those, or your passkey on that very request. A button in the dashboard, an approve
token or the admin token never does, so an agent that can reach your browser or a token can't approve its own
request. The dashboard shows "Approve with passkey" for them: one press, then one touch of your passkey, which is the
approval. A 1Password reveal is shown in plain words (which items, to run what, where, and the agent's reason), with
everything the request holds under Details. A few take your device alone, because the machine that
acts checks its signature itself: a change to your own instruction file, and promoting a guest
([connected fleets](connected-fleets.md#promoting-a-guest)), where the control plane signer builds the text your device shows.

## What a request shows

```
infra on mac-agents wants a secret from 1Password
  op://internal-infra/db/password
  op://terraform/aws-deploy/secret-key
to run: ansible-playbook site.yml
why: apply the database firewall change
once
```

The first line is the request in plain words, built from the names access control checked (the same sentence on
every screen, from Fleetlayer's copy deck). Below it is the agent's text, marked as the agent's (on the dashboard, an
orange bar beside it). A long request that can't be shown whole (about 8,000 characters) isn't put to you at all: it's
refused, and the agent is told to ask for less.

`once` means the approval covers exactly that request, one time. A policy can let an approval hold for a while
(`for: 10m`). It then covers the same session doing the same thing to the same target until it ends. For calls that
always ask (a 1Password reveal), it covers exactly the same call: the same references, command, folder and reason.
Only doing the thing spends a `once` approval: a plugin that first checks whether it may (a peek) leaves it in place,
so looking before acting never asks you twice. For a shared command's run, a tool call through a node's gate and an
"ask each time" secret, a `once` approval goes only to the call that waited for it, never to another identical one.
A call that stops waiting withdraws its request, and the control plane withdraws one whose caller went quiet for two
minutes: approving it then says it's no longer waiting and grants nothing, and the next call asks again.

## Approving with Touch ID or Face ID

Your Mac and your phone each hold an **approver key**: a key made in the device's Secure Enclave that never leaves it
and works only after your fingerprint or face.

When you approve, the device signs that one request: its ID, the fleet, who asked, what for, the exact text you were
shown, and how long it holds. The control plane checks the signature against the request as it stored it. A signature
made for anything else doesn't count: another request, another hold, text changed on the way, or another fleet. The
device saves its fleet when you set it up, shows the fleet's name above each request, and refuses a request the
control plane says is in a different one.

Four things make the prompt trustworthy even with agents running as you on the same Mac:

- **The app fetches the request itself**, by its ID, from the control plane. It shows only what it fetched, and the
  bytes it signs are built from the same fields. Nothing handed to the app (by the plugin that opens it, or anything
  else) is shown or signed, so nobody can put a misleading reason in front of a real Touch ID prompt.
- **Only the signed app can use the key.** The key lives in the app's own keychain group. A program an agent writes
  can't ask the Secure Enclave to sign with it behind a prompt of its own.
- **A refusal needs no fingerprint**, since it only narrows what an agent may do. An approval always needs one.
- **Agents can't use the approval pages through your browser.** The shared browser refuses the fleet's own pages
  (the dashboard, the sign-in service, the control plane), so an agent driving your signed-in Chrome can't click
  Approve or confirm a step-up as you ([Share your signed-in browser](guides/browser.md#the-fleets-own-pages-are-off-limits)).

The same rule holds everywhere you approve: the phone's Needs you tab, the Mac's window, the dashboard, the sign-in
service's step-up page, and any place added later. Each one fetches the request by its ID and shows its own details
next to Approve: the tool or action, its arguments or target, and the session that asked. None of them offers a bare
yes. A link or ID can reach you through anyone (an agent's message, a chat, an email), and whatever text comes with
it can't change what you approve: you approve what the screen shows.

### Where the boundary is

These protections are against agents that aren't you: agents on other machines, and agents running as other Unix
users. They hold whatever those agents can reach. They can't drive your browser except through the shared tool,
which refuses Fleetlayer's own pages, and they can't use your devices' keys.

On your own Mac user it's different. An agent running as you there can do anything your user can: drive Chrome
directly, read your session cookies once the Keychain is unlocked, click in the dashboard. On that user the boundary is
your passkey, Touch ID and Face ID:
- Requests marked strong (an 'ask each time' secret, any call a tool always asks about) need one of them, so an agent
  running as you still can't approve its own.
- An ordinary request approved with a click in the dashboard is only as safe as your Mac user. Keep agents you don't
  trust with that on another Unix user ([Trust](trust.md)).

### Setting it up on a Mac

1. Install the Fleetlayer Approve app (it ships with Fleetlayer's macOS release) in `/Applications`.
2. Open it and click **Set up**. It makes its keys, shows their two fingerprints, and opens your sign-in page, which
   shows the same two beside **They match: add this device with your passkey**. Check they match, and use your
   passkey: that one passkey makes the Mac a device of yours and enrols its key. Nothing else can enrol it: not an
   agent, not a terminal command, not the admin token. (A Mac that's a device already, setting up again, opens the
   enrolment's own page instead, with the same fingerprints and one passkey.)

   The sign-in service needs the app as a client, as it does the phone app ([An app on a person's own device](plugins/signin.md#an-app-on-a-persons-own-device)):
   ```yaml
   clients:
     - name: approve-mac
       device: true
       redirect_uris: ["ai.fleetlayer.approve:/signin"]
   ```
3. Add the plugin that opens the app to the Mac's `node.yaml`, then restart the node:

   ```yaml
   plugins:
     - name: approve-mac
       command: fleetlayer-approve-mac
       grants: [event.subscribe]
       config:
         match: ["*"]            # which requests to show by their target; every one by default
   ```

   The access policy must let it hear requests: `allow: [{who: "plugin:approve-mac@<mac's node>", can: subscribe,
   to: "channel:access"}]`.

The plugin hears each new request and starts the app with only its ID. When you answer somewhere else, it closes the
window. If the window doesn't open, the plugin tries again after 3 seconds, then after 10 and 30 seconds, 2 minutes and
every 5 minutes. This happens just after an install or a restart, when macOS isn't ready to start the app. A restart
of the node shows again every request still waiting, including the ones that arrived while the node was down. A
request whose window you close keeps waiting on your other devices and isn't shown again.

`fleetlayer status` shows a problem when the app isn't installed, the plugin can't hear requests, or a request's
window has failed to open three times. Such a request is still on Needs you and the phone.

### Setting it up on a phone

In the Fleetlayer app, open Settings and tap **Set up** under "Approve from this phone". The app makes its keys and
shows their fingerprints ("Approves" and "Reads"). Then it opens the sign-in page. Check the page shows the same two
fingerprints, and tap **They match: confirm with passkey**.

Until then, "Approve from this phone" asks you to check the fingerprints and confirm with your passkey, and opens the page again.
The same screen lists your other approving devices, each with when it was last used; swipe one to remove it.
"Remove from this phone" removes the key later. In the tab, Approve is a button behind Face ID, so a glance at the
phone never approves anything. Deny needs no Face ID.

**Why it's done this way.** A key that approves as you mustn't be addable by anything running as you, so:
- each device enrols its own key, over HTTPS with its own device sign-in, never through a Fleetlayer node or the
  command line;
- only you approve it, with your passkey and your own check of the fingerprints (32 hex digits each, worked out by
  the sign-in service from the keys themselves);
- an enrolment you don't confirm within 15 minutes lapses.
If the fingerprints on the page don't match your device, tap **They don't match**, on the page or in the app: the
key is removed (or, while the Mac is still signing in, nothing is added), and something else asked to act as you.

**Your first device, and every one after it.**
- **The first device** you enrol approves as soon as you've confirmed it: you enrol a device to use it. It's listed
  at once under "Approving devices" on the dashboard's Access page, and announced on the `access` channel
  (`access.approver`). If you didn't add it, Remove it there or from the phone.
- **Every device after that** also needs a yes from one you already have. The enrolment request shows up on that
  device like any other request, and you approve it with Touch ID or Face ID there. It counts once both are done
  (the passkey on the page with its fingerprints, and the other device's yes), and then it approves at once.

### Keys you no longer use

`GET /v1/approver_keys` lists every key to an admin, and only your own to anyone else: whose it is, its name, where it
was made, and when it was last used.
`DELETE /v1/approver_keys/<id>` removes one for good. The phone app does both from Settings. A key whose person leaves
the tenant stops working at once, and one whose person is no longer an admin decides only the requests that go to
them. Anyone in the fleet enrols a key for themselves, not only an admin: a member's key decides the requests that
go to them (their own agents' requests, under the default rules), and nothing else.

## Taking an approval back

An approval holds for as long as its rule's `for:` says: ten minutes, a day, or a year for a lease's mail filter. To
end one sooner, open the dashboard's **Access** page: **Standing approvals** lists every approval that holds now, with
when it runs out, and **Revoke** ends it. From the command line, `fleetlayer admin approvals list --held` shows the
same list and `fleetlayer admin approvals revoke <id>` ends one.

From then on it lets nothing through and never renews with use. The agent's next try asks you again, as if it had
never been approved. Whatever it did while it held stays done, and a connection already open under it (a browser
session approved with Touch ID) keeps going until it closes, at most a day.

Whoever may decide a request may revoke its approval, with the same tokens. You don't need Touch ID or a passkey,
since revoking only takes rights away. The list leaves out three kinds, which end their own way: a role's window, which
you close from the same page (or `fleetlayer admin role deactivate <role>`), a support window, which you close so its
record shows it opened and closed, and an approval for a single use, which is used or lapses within the hour. Each
revoke goes into the audit log. One from the dashboard or the API is also announced as `access.revoked` on the
`access` channel; one from the command line isn't, since only the running control plane publishes events. To refuse
something for good, add a `deny:` rule to your [access policy](access-control.md).

## For plugins and actions: asking the person

Anything a node checks with the control plane can wait for you. Plugins and actions don't build their own approvals:

- **Shared tools** behind the [MCP gate](access-control.md#the-mcp-gate) are asked call by call. `call_targets` names
  a call by the parts of its arguments that matter, and `for: once` binds an approval to its exact arguments. The
  1Password plugin's `reveal` works this way ([1Password](plugins/1password.md#ask-each-time)).
- **Shared commands** are asked run by run, showing the program and every argument
  ([Run approved commands on another machine](guides/shared-commands.md)).
- **Role windows, session starts, messages and sync** follow the policy's `ask:` rules
  ([Access control](access-control.md)).
- **Fleet instructions an agent proposes** are always strong: approved only with Touch ID, Face ID or a passkey, by one
  of the tenant's admins, never from a token or the command line. The request shows what the control plane built from
  the stored texts (the diff, the new text in full, the agent's reason as its own words, and a banner when the agent
  reads outside data), and a device signs exactly that ([Proposing a change](guides/agent-instructions.md#proposing-a-change)).

Each request is an `access.ask` event on the `access` channel, with the request's ID, access control's line, who
asked, the verb, the target and the agent's detail (marked as outside data). Each answer is an `access.decided`
event, with the ID, whether it was approved and who decided, and each approval taken back early is an
`access.revoked` event, with the ID and who revoked it. Whatever shows requests elsewhere (a chat bot, a pager)
can subscribe to both. With more than one person who signs in, an agent subscribed to `access` gets only what's about
its own person (or team): requests, refusals and new approver keys of theirs and their agents, and the requests they
decide (an admin's agents also get the requests that go to nobody in particular). Another person's agents never read
them, nor their agents' words. The `secrets` channel works the same way: a redacted secret reaches the agents of its
machine's owner, and the admins' agents when nobody owns the machine. A tenant's own machine counts as the admins'.

On a control plane whose approvals come only from people's device chains (hosted control planes, `chain_approvals`), only a device on
your own chain approves (from the command line, until the apps follow), tokens and the dashboard only refuse, and each
request is decided on its own person's chain: see
[Approve from a device on your chain](device-chains.md#approve-from-a-device-on-your-chain).

## The device API

The Fleetlayer apps use these endpoints, and so can any other device that keeps its keys in secure hardware. Keys are
P-256. Public keys are sent as base64 of the uncompressed point (65 bytes, X9.63). Signatures are ECDSA with SHA-256,
ASN.1 DER, in base64.

| Call | What it does |
|---|---|
| `GET /v1/approvals` | Pending requests (newest first), each with `line` and `parts` |
| `GET /v1/approvals/<id>` | One request, `{request: {id, from, verb, to, detail, holdMs, createdAt, status, detailBy?}, line, parts}`: `line` is the request in plain words, worded by the copy deck, and `parts` is the same sentence in pieces (`{t: "name" \| "machine" \| "code" \| "text", s}`), so every app shows the names in its sans, computers in grey and code in mono; `detailBy: "fleetlayer"` when the control plane wrote the detail (a proposed instructions change), so it isn't titled as the agent's words |
| `POST /v1/approvals/<id>` `{approve}` | Decide it, signed |
| `GET /v1/approvals?held=1`, `POST /v1/approvals/<id>/revoke` | The approvals that hold now, and taking one back ([above](#taking-an-approval-back)); revoking takes an admin, approve or delegate token, unsigned |
| `POST /v1/approver_keys` `{name, signKey, readKey}` | Enrol a key, with the device's own device token (phone or Mac app) |
| `GET /v1/approver_keys`, `DELETE /v1/approver_keys/<id>` | List and remove keys |

A device signs with three headers: `Fleetlayer-Approver-Key` (its key's ID), `Fleetlayer-Approver-Signature`, and
for reads `Fleetlayer-Approver-Time` (Unix milliseconds, within five minutes of the control plane's clock).

A read is signed by the read key (no fingerprint). The bytes, each line ending in a newline, are:

```
fleetlayer approver read v1
key <key ID>
request <request ID, or * for the list>
at <the time header>
```

A decision is signed by the sign key, which needs a fingerprint. A refusal may use the read key. The bytes are one
line per field, each the field's name, the value's length in bytes, a colon and the value:

```
fleetlayer approval decision v2
id <len>:<id>
tenant <len>:<the tenant's ID>
issuer <len>:<the sign-in service's issuer, without a trailing /, or - when there's none>
decision <len>:approve or refuse
from <len>:<from>
verb <len>:<verb>
to <len>:<to>
detail-sha256 <len>:<SHA-256 of the detail, lower-case hex, or - when there's none>
hold-ms <len>:<holdMs>
created-at <len>:<createdAt>
```

The tenant and issuer bind a decision to one fleet of one install, so a key enrolled in two fleets can't have a
signature from one used in the other. The device takes them from its own saved copy, never from the request: the
enrolment's answer (`POST /v1/approver_keys`) carries `fleet: {id, name, issuer}`, which the app saves with the key,
and `GET /v1/approvals/<id>` carries the same `fleet`, which the app only compares with its copy. A mismatch, or no
`fleet` at all, is refused before anything is signed. A key enrolled before v2 saves its fleet once from `GET
/v1/approver_keys` (also `fleet`), the next time its app reaches the control plane. The control plane and the
sign-in service accept only v2.

A decision takes no `for`: it holds for what the request asked. `404` means someone answered first. `403` means the
signature doesn't match the request as it stands, or the key isn't active. The control plane's tests hold a worked
example (`approvers.rs`, `canonical_bytes_match_the_shared_test_vector`), and the apps' tests check
the same vector (`ApprovalTests`, `VectorTests`).

Enrolling (`POST /v1/approver_keys` with the device's own token) files an `enroll` request on
`approver:<handle>/<key ID>`. It's approved one way only:
- the person's passkey on that request at the sign-in service's `/stepup?tenant=<fleet ID>&approval=<id>` page, which
  shows the key's name and fingerprints: its button is "They match: confirm with passkey", so the passkey is also the
  person's word that they match. "They don't match" there refuses it without a passkey.

`POST /v1/approvals/<id>` refuses to approve an enrolment, whatever the token, the admin token included. It may still
refuse one. Until it's approved the key decides nothing, and a pending key lapses after 15 minutes. When the person already
has an active key, the new one also needs that key's signed approval of the enrolment request (a signed
`POST /v1/approvals/<id>`). The answer is `{vouched: true, waiting: "match"}` until the passkey half is done too. A
key approves from the moment it's activated (`usableAt`; a key enrolled before 3 December 2026, while a person's first
key still waited ten minutes, may refuse before then but not approve). Each newly active key is announced as an `access.approver` event. A read signed by a
key that isn't active answers `403`, saying whether the key "is pending", "is lapsed" or "is removed". A device token removes only its own person's keys. A key a device enrolled with its own token is removed with that device: removed by hand, signed out everywhere, or
after 90 days unused.

`/stepup` returns to `return=` only in three places:
- its own origin;
- a client's redirect origin;
- the phone app's own `ai.fleetlayer.mobile:/stepup`.
