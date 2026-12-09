- **Take an approval back before it runs out** (sc-10504). An approval given `for: 365d` (a lease's mail filter, say)
  no longer has to last the year: the dashboard's Access page lists the **Standing approvals**, each with **Revoke**,
  and `fleetlayer admin approvals list --held` and `approvals revoke <id>` do the same from the command line
  (`GET /v1/approvals?held=1`, `POST /v1/approvals/<id>/revoke`). A revoked approval lets nothing more through and never
  renews; the agent's next use asks again. Whoever decides such a request may revoke it, with no passkey (it only takes
  rights away). Each revoke is in the audit log and is an `access.revoked` event on the `access` channel.
