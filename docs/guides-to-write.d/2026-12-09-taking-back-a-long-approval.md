## An approval given for a year by mistake

- **What it is:** an approval holds for as long as its rule's `for:` says, and some rules ask for a long one (a lease's
  mail filter suggests `for: 365d`). Approving the wrong one meant it lasted the year; the only way out was a `deny:`
  rule, which refuses that target for good.
- **How it was solved:** sc-10504 added Revoke. The dashboard's Access page lists the Standing approvals, each with
  Revoke for whoever decides such a request; `fleetlayer admin approvals list --held` and `approvals revoke <id>` do the
  same, and so do `GET /v1/approvals?held=1` and `POST /v1/approvals/<id>/revoke`. The agent's next use asks again.
  Gotchas: a role's window is closed rather than revoked, an approval for one use isn't listed (it's used or lapses
  within the hour), and a connection already open under a strong approval runs until it closes (at most a day).
- **Where it lives now:** `docs/approvals.md` (Taking an approval back), `docs/plugins/leases.md` (Approval). The
  guide: approvals that last, and how to end one.
