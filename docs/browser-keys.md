# Browser keys

A browser key signs a browser in to a control plane's [view-only dashboard](dashboard.md) as one person, when the control plane has no
[sign-in service](sso.md): a hosted cell before its owner sets one up, for example. The control plane's owner adds it from the
Fleetlayer phone app with their [fleet key](plane-root.md) admin key. The control plane takes a browser key only in a
statement signed by a current admin of the fleet key, so the admin token, and whoever runs the control plane's machines with
it, can't add one.

Two things are trusted at pairing. Whoever serves the pairing page (for a hosted cell, the hosting provider) makes the
key in your browser and shows you its fingerprint, so a page that lied could hand you its own key to approve. And
before the control plane has a fleet key, whoever holds its setup code decides who its admins are: set the fleet key up from your own
phone first.

A browser key is for viewing only. The dashboard it signs in to reads as its person with a `view` token
([access control](access-control.md)), so nothing it does changes the fleet.

## Pairing a browser

1. The dashboard's pairing page makes an ECDSA P-256 key in the browser with WebCrypto. The key can't be exported,
   and only pages from the dashboard's own address can use it. The page shows the key as a QR code, a **Copy code**
   button, and the key's fingerprint:

   ```
   fleetlayer-browser:1?plane=<plane ID>&key=<public key>&origin=<the dashboard's origin>&label=<what the browser calls itself>
   ```

   `key` is the uncompressed point (65 bytes, starting `0x04`) in base64url without padding. `origin` is
   `https://host[:port]`, as the browser's `location.origin` writes it (no default port). `label` is at most 64
   bytes.
2. In the Fleetlayer app (Settings, Recovery kit, Browsers, Pair a browser), the owner scans the code (or pastes it,
   for a browser on the phone itself). The app refuses a
   control plane it holds no admin key for, and any origin but that of the dashboard the control plane names in
   `/.well-known/fleetlayer` (`dashboard`, its origin taken as a browser takes it: no path or default port). It shows the label as the browser's own claim, and the fingerprint to
   compare with the one on the pairing page.
3. The owner picks who the browser is for: someone the control plane already has, or a new person, whom the control plane makes on first
   use (a person who never signs in, as [`fleetlayer admin person add`](access-control.md) makes). The app signs an enrol statement
   with the owner's admin key and sends it to the control plane.
4. The pairing page signs in with the key ([Signing in](#signing-in)).

The app takes codes only from its own scanner or paste box. It doesn't register `fleetlayer-browser:` as a link, so a
web page can't open its confirm screen.

## Statements

Statements use the fleet key's format: a header line, then one `name length:value` line per field, where `length`
is the value's length in bytes, and each line ends with `\n`. Times are in seconds. The signature is over those bytes:
ASN.1 DER for an ES256 admin key (as the Secure Enclave makes them), 64 bytes for EdDSA. Both are sent as base64url
without padding.

**Enrol.** Header `fleetlayer browser key v1`, then these fields, in this order:

| Field    | Value                                                                                     |
| -------- | ----------------------------------------------------------------------------------------- |
| `plane`  | the control plane's ID (`fp_…`, or `fk_…` for one set up around its owner's recovery kit)  |
| `root`   | the fleet key's ID (`fr_…`)                                                              |
| `key`    | the browser's public key, as in the code                                                  |
| `origin` | the dashboard's origin, as in the code                                                    |
| `label`  | the browser's label, 1 to 64 bytes, no control or invisible formatting characters         |
| `handle` | the person's handle: lowercase letters, digits, `.`, `_` and `-`, at most 64, not `p_…`   |
| `person` | `new` (the handle must be free) or `existing` (the control plane must have it)                    |
| `name`   | a new person's display name, 1 to 100 characters; empty for an existing person            |
| `scope`  | `view`                                                                                    |
| `at`     | when it was signed                                                                        |
| `by`     | the signing admin key's ID                                                                |

`POST /v1/browser_keys` with `{"statement": {…the fields…}, "sig": "…"}` (`at` a JSON number, the rest strings).
A bearer token sent with a statement is ignored: the statement alone decides. The control plane takes it only when:

- `by` is an admin in the fleet key's latest version, and the signature is good;
- `plane` and `root` are this control plane's;
- `at` is within five minutes of the control plane's clock, so a statement can't be kept and used much later;
- `origin` is the dashboard `control.yaml` names (`dashboard`), and `scope` is `view`;
- the key was never enrolled before. A revoked key stays on record, so sending a statement again does nothing;
- the person has fewer than 10 active browser keys.

It answers `{kid, person, handle, label, fingerprint}`, or a status with a plain-text reason: 400 for a malformed
statement, 403 for a signature, admin, control plane, fleet key, time or origin it refuses, 404 for an `existing` person it doesn't
have, and 409 for a key enrolled before, a `new` handle that's taken, too many keys, or a control plane with no root or no
dashboard. Each key added is on the audit record, with its fingerprint.

**Revoke.** Header `fleetlayer browser key revoke v1`, fields `plane`, `root`, `kid`, `at`, `by`. Send it as the body
of `DELETE /v1/browser_keys/<kid>`.

**List.** Header `fleetlayer browser keys list v1`, fields `plane`, `root`, `at`, `by`. `POST /v1/browser_keys/list`
with it answers every key, for the app's list of paired browsers.

## Listing and revoking

`GET /v1/browser_keys` answers `{keys: [{kid, handle, label, origin, status, createdAt, lastUsedAt, fingerprint}]}`:
every key for the admin token, and their own for a person's device. `DELETE /v1/browser_keys/<kid>` revokes a key, with
the admin token, the device of the person it's for, or a signed revoke statement. A key is also revoked when its person
is signed out everywhere or removed, and after 90 days unused, as a device is.

## Signing in

The browser never calls the control plane: the dashboard does, with its `view` token. Any other token is refused, so
a browser key signs someone in only to a view-only dashboard.

1. `POST /v1/browser_keys/challenge` `{kid}` answers `{challenge, plane, expiresAt}`: 32 random bytes in base64url,
   for that key only, usable once within a minute. The control plane keeps only its hash. At most five wait for one
   key: asking for a sixth drops the oldest, so asking for challenges nobody answers can't stop a browser signing in.
2. The browser signs, with its key, header `fleetlayer browser login v1` and the lines `plane`, `origin`, `kid` and
   `challenge`, in the statements' format. The signature is WebCrypto's: r‖s, 64 bytes, sent in base64url.

   ```
   fleetlayer browser login v1
   plane 29:fp_abcdefghijklmnopqrstuvwxyz
   origin 24:https://dash.example.com
   kid 16:<the key's ID>
   challenge 43:<the challenge>
   ```

3. `POST /v1/browser_keys/verify` `{kid, challenge, origin, sig}` answers `{person, handle}`. The challenge is used up
   whatever the answer, and a wrong one, an expired one or one for another key gets 403.
4. `GET /v1/browser_keys/<kid>/status` answers `{person, handle}` while the key can still sign in. The dashboard asks
   at least every minute, and signs the browser out when it gets 403.

Each of these answers 403, the same whatever the reason, unless the key is active, its person is still a member, it has
signed something in the last 90 days, and the origin it was paired on is the control plane's dashboard as `control.yaml` names
it now. `verify` also needs the request's origin to be that one. So revoking a key, removing its person, or moving the
dashboard signs the browser out within a minute.

Only a signature counts as using a key (recorded at most once an hour), not the dashboard's rechecks. A dashboard asks
the browser to sign a new challenge at least once a day, so a browser left open still signs, and a key nobody uses
expires after 90 days.

The sign-in tells the dashboard who is at the browser. It doesn't narrow what the dashboard's view token may read at the
control plane: a view token reads as whichever person the dashboard names, and a compromised dashboard learns nothing
from these routes beyond the person behind a key ID it already holds. It still can't change anything.

## The dashboard's side

`browser_keys: true` in a [dashboard's settings](dashboard.md#set-it-up) turns this on. It needs `view_only`,
`base_url` (the address browsers are paired on, which must be the dashboard the control plane names) and a `view` token, and
can be set with or without `signin` and `login_file`.

A dashboard started beside its control plane (a [hosted cell's](cells.md)) gets both from files, so nobody runs a
command: the dashboard reads `base_url_file`, and the control plane, in its control.yaml,

```yaml
dashboard_file: /secrets/cell/dashboard-url   # the dashboard's address, read at start, in place of dashboard:
view_token_at_start: { name: dashboard, token_hash_file: /secrets/cell/view-token-hash }
```

`view_token_at_start` adds the `view` token whose SHA-256 (64 hex digits) is in the file, or replaces its hash when it
changed, at each start, so a token deleted by hand comes back at the next one. It never makes or changes a token of
another scope: if a token of that name has one, the control plane logs an error and sets no view token. A missing file
adds nothing.

- **`/_/browser`** pairs and signs in. Its script (`/_/assets/browser-key.js`, no inline script) makes the key the
  first time and keeps it in IndexedDB for the dashboard's origin. It asks for a challenge; while the key isn't paired
  yet the page shows the code, its QR code (drawn by the dashboard as an SVG), **Copy code** and the fingerprint, and
  tries again every 3 seconds for 15 minutes. **Make a new key for this browser** replaces the key it keeps. The sign-in
  page sends a browser here when browser keys are the only way in, and links here otherwise.
  After **Sign out**, the page waits for **Sign in with this browser** instead of signing straight back in (for the
  rest of that tab's life), so a shared computer stays signed out; only unpairing the browser in the app takes its key
  away.
- **`POST /_/browser/code`**, **`/_/browser/challenge`** and **`/_/browser/verify`** are the page's own: each needs a
  JSON body and an `Origin` of the dashboard's. The dashboard works out the key's ID from the public key and sends the
  control plane its own origin, from `base_url`, never one the browser names. Each address may make 60 of these requests a minute.
- A signed-in browser gets the dashboard's usual session cookie (HttpOnly, SameSite=Strict, 12 hours), after which the
  page signs a new challenge. Every page asks the control plane whether the key can still sign in, at most once a minute
  per key. A "no" ends every session of that key and sends the browser back to `/_/browser`; no answer shows nothing
  until the control plane answers again. A browser-key session only looks: it never acts, even on a dashboard that isn't
  view-only (which can't offer browser keys anyway).

`fleetlayer-dashboard demo --browser-keys` shows a hosted control plane's dashboard as its owner sees it: view-only, a made-up
person signed in with a browser key, and `/_/browser` with a made-up code.

## Test vector

From `crates/fleetlayer-control/src/browser_keys_tests.rs`. The enrol statement for these fields, with
`by 16:a5sbjwybk7ijhmhg`:

```
fleetlayer browser key v1
plane 29:fp_abcdefghijklmnopqrstuvwxyz
root 29:fr_abcdefghijklmnopqrstuvwxyz
key 87:BM4NSUEPcqvdXqYZl0hPk_t8PyYmSVJjjjFJh0avbrmwea-DkGxwP6SFy1G8Q0Kxw2GVG8pm9O8H2QNr8SRfhbk
origin 24:https://dash.example.com
label 13:Chrome on Mac
handle 3:lee
person 3:new
name 8:Lee Park
scope 4:view
at 10:1765000000
by 16:a5sbjwybk7ijhmhg
```

- The browser key's fingerprint: `ae24 62ea faf6 cd6f 6e21 c9ae 5cb1 3ad5`.
- ES256 admin key `BLnsPArJ01K8_bw3uO7K6OIdymEbQTW-lZ79tkSTr-uyDeXhv7MI8pkblOjXBLG33tlHnmqXSw4X-pN3Qmm5G8U` (kid
  `a5sbjwybk7ijhmhg`). One good signature (ECDSA signatures differ each time):
  `MEUCIQC5Rz2yWcUPY0EYavTcHCd6s6vPlRue3ILfvMTVN2N2aAIgXAl-_3b9DKVFoKCMaGFQwDd8-rAgzVUn4x-qkwUNQ1w`.
- EdDSA admin key from the seed of 32 bytes of `0x07` (kid `72asyextvngonlc5`): the same statement with
  `by 16:72asyextvngonlc5` has the signature
  `KLdc2FQcONBuMVZrEiYge8aEJRCd_spYYTXKmYkcp1atHOBwut1kKItU6njetXo9Lk_qDu4bi20BTBnKx1TtAQ`.
