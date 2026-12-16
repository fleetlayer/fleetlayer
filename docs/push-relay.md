# The push relay

Apple and Google deliver notifications to an App Store or Play app only when they're signed with the app maker's
keys. The push relay, `fleetlayer-push`, holds those keys, so no control plane has to. The control plane never sends
it a readable notification:

- **A phone registers its push token with the relay** and gets back a handle. The phone gives the handle only to its
  own control plane, together with a key the phone made.
- **The control plane encrypts each notification end to end to the phone's key** and sends the encrypted push to the
  handle. The relay, Apple and Google see only that something arrived for that phone.
- **The handle is the permission.** There are no sender accounts. Whoever holds a handle can send encrypted pushes to
  that one phone and do nothing else. The relay keeps only the handle's hash.

The iPhone app uses the public relay at push.fleetlayer.ai. The Android app has no push notifications yet. The relay
already takes Google's pushes for when it does. You only run your own relay if you build and sign the apps yourself.

## What the phone opens

Encrypted inside each push is a small JSON note, which only the phone can open. Its fields:

- `v`: 1.
- `kind`: `blocked`, `question`, `approval`, or `badge` for a badge update (below).
- `title` and `body`: the notification's words.
- `at`: when it was sent.
- `count`: the person's [Needs you](plugins/questions.md#needs-you) count, for the app icon's badge.
- `open`: what a tap opens. It holds the session (`node`, `sessionId`) or the approval (`approval`), and the item's
  Needs you ID (`todo`).

## Keeping the badge right

A notification carries the count when it's sent, but nothing in it can lower the count when you answer something on
the dashboard or in a terminal. So the control plane also sends **badge updates**. Whenever a person's Needs you count
changes, each of their phones gets the new number within seconds. That includes a question answered or withdrawn,
a request decided and a snooze ending. A phone's app has to say, when it turns push on, that it opens badge updates.
An older app never gets one.

A badge update is a note like the others, `{"v": 1, "kind": "badge", "count": 2, "at": …}`, sealed the same way. The
control plane sends it to `POST /v1/badge` with `{handle, sealed}` and no other fields. The relay delivers it
silently: Apple gets a background push (`content-available`, priority 5) and Google a data message at normal
priority, both collapsed under `badge` so a phone keeps only the newest. The app opens it in the background and sets
its icon's number. A relay from before badge updates answers 404, and the control plane tries again later.

## Running it

`fleetlayer-push --config push.yaml` reads one settings file:

- the apps it serves, each with its Apple key (`.p8`) or Firebase service account file;
- the directory for its one SQLite database;
- its rate limits;
- optionally, the uptime check described below.

## Knowing it works

There are two checks. Use both.

- **`GET /healthz`** answers from the sends the relay has made in the last hour. It answers 503 in two cases:
  - **Apple or Google refused the relay itself** (an expired or revoked key, a wrong team or topic, a Firebase account
    that lost its rights), and no send has got through since.
  - **More than half of a platform's last 20 sends failed for reasons that aren't one phone's.** This takes at least 5
    such sends, and covers Apple or Google being unreachable, answering 5xx, or refusing the request.

  Failures that belong to one phone never fail health: a token that's gone, a phone at its own rate limit, or a token
  that belongs to another sender. The body is JSON:

  ```json
  {
    "ok": false,
    "problems": ["apns: the relay's key or account is refused: Apple answered 403 ExpiredProviderToken"],
    "windowSeconds": 3600,
    "platforms": {
      "apns": {"sent": 41, "gone": 2, "failedPhone": 0, "failedProvider": 0, "refused": 1,
               "lastError": {"at": "2026-12-06T03:10:00Z", "message": "Apple answered 403 ExpiredProviderToken"}},
      "fcm": {"sent": 12, "gone": 0, "failedPhone": 1, "failedProvider": 0, "refused": 0, "lastError": null}
    }
  }
  ```

  An uptime checker asserts `[STATUS] == 200` and `[BODY].ok == true`. The relay can only judge from sends it has
  made, so a quiet relay looks healthy.
- **`POST /v1/check`** (with the check's bearer token) sends a real silent push to each test phone set up under
  `check:` and answers 503 if any doesn't go through. It catches a broken key even when nobody is sending. Run it
  every half hour or so: each run is a real push.

`lastError` carries Apple's or Google's reason, never a phone's push token.
