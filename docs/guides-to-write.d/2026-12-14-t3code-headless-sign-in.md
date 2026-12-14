## Signing a local tool in to T3 Code's MCP endpoint without a browser

**What it is:** T3 Code's `/mcp` endpoint takes outside agents through OAuth, and its consent page expects a person in
a browser. A plugin or script running as the same user on the same machine has no browser, and `t3 auth session issue`
gives a token whose mode is capped at approval-required.

**How it was solved:** sign in with a pairing code instead of the consent page. `t3 auth pairing create --json --ttl 5m
--scope orchestration:read --scope orchestration:operate` (plus `settings:write` and `source-control:write` for Full
access) prints a one-time `credential`. Register a public client (`POST /oauth/mcp/register`, no secret), approve with
`POST /oauth/mcp/decision` and `decision: {_tag: "pairing-code", access: "full-access", code}` beside the usual PKCE
authorization fields, read the code from the `redirectTo` it answers, and trade it at `/oauth/mcp/token`. The token
lasts 30 days. Calls then use MCP's stateless 2026-07-28 form (`mcp-method`, `mcp-name` and `mcp-protocol-version`
headers and `_meta` in params), which also opens T3 Code's `events/poll` and `events/stream`.

**Where it lives now:** `plugins/t3code/src/t3.rs` and docs/plugins/t3code.md. It belongs in a guide on putting T3 Code
in the fleet.
