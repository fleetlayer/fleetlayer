# Approvals

Some things your agents do wait for you first. That might be a deploy, a message to a stranger, a role's admin window,
or a secret marked "ask each time". Your [access policy](access-control.md) decides which ones (its `ask:` rules).
Each request reaches you wherever you are, with everything you need to decide:

- who asks: the session and its machine;
- what it wants to do, and to what;
- the agent's own words: its reason, and the call or command it wants to run.

You answer in whichever place you see it first:

- **On your phone:** the Fleetlayer app's Approvals tab. Approve with Face ID, or refuse.
- **On your Mac:** a window opens with the request, ready for your fingerprint. Touch to approve ("Touch ID to
  approve"), or press Refuse.
- **In the dashboard:** the Access page, from any browser you're signed in on.

The first answer wins, and the others close. Every request and every answer goes into the audit log.

## What a request shows

```
infra@mac-agents wants to call reveal on 1password@secrets
  op://internal-infra/db/password
  op://terraform/aws-deploy/secret-key
to run: ansible-playbook site.yml
why: apply the database firewall change
once
```

The first line is access control's own wording, built from names it checked. Below it is the agent's text, labelled
as the agent's. A long request that can't be shown whole (about 8,000 characters) isn't put to you at all: it's
refused, and the agent is told to ask for less.

`once` means the approval covers exactly that request, one time. A policy can let an approval hold for a while
(`for: 10m`). It then covers the same session doing the same thing to the same target until it ends.

## Approving with Touch ID or Face ID

Your Mac and your phone each hold an **approver key**: a key made in the device's Secure Enclave that never leaves it
and works only after your fingerprint or face.

When you approve, the device signs that one request: its ID, who asked, what for, the exact text you were shown, and
how long it holds. The control plane checks the signature against the request as it stored it. A signature made for
anything else doesn't count: another request, another hold, or text changed on the way.

Three things make the prompt trustworthy even with agents running as you on the same Mac:

- **The app fetches the request itself**, by its ID, from the control plane. It shows only what it fetched, and the
  bytes it signs are built from the same fields. Nothing handed to the app (by the plugin that opens it, or anything
  else) is shown or signed, so nobody can put a misleading reason in front of a real Touch ID prompt.
- **Only the signed app can use the key.** The key lives in the app's own keychain group. A program an agent writes
  can't ask the Secure Enclave to sign with it behind a prompt of its own.
- **A refusal needs no fingerprint**, since it only narrows what an agent may do. An approval always needs one.

### Setting it up on a Mac

1. Install the Fleetlayer Approve app (it ships with Fleetlayer's macOS release) in `/Applications`.
2. Enrol it, from a terminal on the Mac:

   ```sh
   fleetlayer approver enroll --person <your handle> --name "MacBook Touch ID"
   ```

   This makes the keys and files a request that only you can approve. Approve it in the dashboard with your passkey
   (the "Approve with passkey" button): your passkey on that request enrols the key. The request shows the key's
   fingerprints: check they match the ones the command printed.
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
window. `fleetlayer status` shows a problem when the app isn't installed or the plugin can't hear requests.

### Setting it up on a phone

In the Fleetlayer app, open Settings and tap **Set up** under "Approve from this phone". The app makes its keys and
shows their fingerprints ("Approves" and "Reads"). Then it opens the sign-in page, where your passkey approves the
enrolment in one step. Until then, the Approvals tab says "Waiting for your passkey", and "Confirm with your passkey"
opens the page again. "Remove from this phone" removes the key later. From then on
the Approvals tab lists what waits for you, with a badge. Approve is a button behind Face ID, so a glance at the phone
never approves anything. Refuse needs no Face ID.

### Keys you no longer use

`GET /v1/approver_keys` lists every key: whose it is, its name, where it was made, and when it was last used.
`DELETE /v1/approver_keys/<id>` removes one for good. The phone app does both from Settings. A key whose person stops
being one of the tenant's admins stops working at once.

## For plugins and actions: asking the person

Anything a node checks with the control plane can wait for you. Plugins and actions don't build their own approvals:

- **Shared tools** behind the [MCP gate](access-control.md#the-mcp-gate) are asked call by call. `call_targets` names
  a call by the parts of its arguments that matter, and `for: once` binds an approval to its exact arguments. The
  1Password plugin's `reveal` works this way ([1Password](plugins/1password.md#ask-each-time)).
- **Shared commands** are asked run by run, showing the program and every argument
  ([Run approved commands on another machine](guides/shared-commands.md)).
- **Role windows, session starts, messages and sync** follow the policy's `ask:` rules
  ([Access control](access-control.md)).

Each request is an `access.ask` event on the `access` channel, with the request's ID, access control's line, who
asked, the verb, the target and the agent's detail (marked as outside data). Each answer is an `access.decided`
event, with the ID, whether it was approved and who decided. Whatever shows requests elsewhere (a chat bot, a pager)
can subscribe to both.

## The device API

The Fleetlayer apps use these endpoints, and so can any other device that keeps its keys in secure hardware. Keys are
P-256. Public keys are sent as base64 of the uncompressed point (65 bytes, X9.63). Signatures are ECDSA with SHA-256,
ASN.1 DER, in base64.

| Call | What it does |
|---|---|
| `GET /v1/approvals` | Pending requests (newest first) |
| `GET /v1/approvals/<id>` | One request, `{request: {id, from, verb, to, detail, holdMs, createdAt, status}, line}` |
| `POST /v1/approvals/<id>` `{approve}` | Decide it, signed |
| `POST /v1/approver_keys` `{name, signKey, readKey}` | Enrol a key, with a phone's device token |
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
fleetlayer approval decision v1
id <len>:<id>
decision <len>:approve or refuse
from <len>:<from>
verb <len>:<verb>
to <len>:<to>
detail-sha256 <len>:<SHA-256 of the detail, lower-case hex, or - when there's none>
hold-ms <len>:<holdMs>
created-at <len>:<createdAt>
```

A decision takes no `for`: it holds for what the request asked. `404` means someone answered first. `403` means the
signature doesn't match the request as it stands, or the key isn't active. The control plane's tests hold a worked
example (`approvers.rs`, `canonical_bytes_match_the_shared_test_vector`).

Enrolling files an `enroll` request on `approver:<handle>/<key ID>`. Only that person can approve it, in one of two
ways:

- **With their passkey** at the sign-in service's `/stepup?approval=<id>` page. For an enrolment, that step-up is the
  approval itself.
- **By signing** with another active key of theirs.

Until then the key decides nothing. A read signed by a key that isn't active answers `403`. `/stepup` returns to
`return=` only at its own origin, at a client's redirect origin, or at the phone app's own `ai.fleetlayer.mobile:/stepup`.
