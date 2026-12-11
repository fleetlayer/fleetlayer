## Signing webhooks from your own service so agents can trust them

**What it is:** your own service (a deploy script, a monitor, a home automation) posts webhooks to an endpoint your
agents hear. Without a signature, anyone who learns the endpoint's address can forge an event. A forged "deploy
finished" or "alert resolved" then reaches an agent that acts on it.

**How it was solved:** endpoints take any sender that signs by the Standard Webhooks spec (standardwebhooks.com). The
`webhook-id`, `webhook-timestamp` and `webhook-signature` headers carry an HMAC of the id, the timestamp and the body.
Give the endpoint the secret with `fleetlayer admin endpoint secret <id> --secret-file <f>`. A delivery more than five
minutes old is refused as a replay, so the sender's clock must be right. The spec has libraries for most languages.

**Where it lives now:** docs/events.md (Signatures), docs/guides/monitoring.md. It belongs in a guide to sending your
own events to agents, with a short sender in shell and in Python.
