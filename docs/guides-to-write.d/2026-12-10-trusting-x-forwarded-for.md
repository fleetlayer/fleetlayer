## Every client shares one address, or a client picks its own: X-Forwarded-For and `trusted_proxies`

**What it is:** a service that limits per address, or records where a sign-in came from, has to decide whose
address a request has. Behind a reverse proxy, the connection's address is the proxy's, so every client looks like
one: they share one limit, and security emails name the proxy. With nothing in front, X-Forwarded-For is whatever the
client wrote, so believing it lets a client pick a fresh address for every request (past "ten a minute from one
address") and choose the address its security events record. Fleetlayer's sign-in service believed one proxy by
default until sc-11826, even with nothing in front. Its security events also read the header without ever seeing the
connection, so with no proxy configured they recorded no address at all.

**How it was solved:** `trusted_proxies` is the number of proxies in front that add to X-Forwarded-For. The client's
address is the entry that many from the right, never the leftmost, which the client writes. It defaults to 0, the
connection's own address. Behind Traefik, Caddy or nginx, set 1. Every place that records an address takes the
connection too (axum's `ConnectInfo`, through `into_make_service_with_connect_info`), so 0 really means the
connection. The setting moved to the top level of the sign-in config, where it applies with or without `workload:`,
and an old `workload: trusted_proxies` stops the service at start rather than quietly falling back to 0.

**Where it lives now:** `plugins/signin` (`workload::source`, `App::seen`, `proxy_tests.rs`), the settings table in
`docs/plugins/signin.md`, and the changelog's upgrade step. It belongs in the guide to putting Fleetlayer's web pieces
behind a reverse proxy, beside the other plugins' `trusted_proxies` (pages, ai-auth, the dashboard), which list
proxy addresses instead of counting them. That difference is worth a line in the guide.
