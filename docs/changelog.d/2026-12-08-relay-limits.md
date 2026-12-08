- **The relay's limits count each client** (sc-11355, sc-11356, from the security review). A client (an IPv4 address,
  or an IPv6 /64) has its own share of a name's connections, rate and monthly bytes, checked before the name's, so a
  stranger who learns a name from the certificate logs can't use up its owner's limits. One client holds at most 16
  of the shared handshake slots, a connection that hasn't sent its PROXY header in 2 seconds is closed, and a
  connection to the relay's own API that passes nothing for 5 minutes is closed. The daily limit on new names counts
  a /64 (and an IPv4-mapped address as its IPv4 one) as one address, in one statement, so racing claims can't pass
  it. The relay tells the control plane each connection's client, so the plane's limits per address and its audit
  log see the real client. A connected tunnel counts as seen even when idle, and a plane carries at most 512 relayed
  connections at once. On a control plane's HTTPS listener, `/healthz` answers only `{"ok"}` with its status; the
  full answer stays on the plain listener. The relay's image moves `:main` only after its checks, and only from main.
- **Many clients together can't cut a name off** (sc-11355, from the security review's second look). A name's monthly
  bytes now only flag it (`namesPastMonthlyBytes` in the relay's `/healthz`, and a warning) instead of refusing
  everyone, its own rate and connections are many client shares wide (100 a second, 1,024 open), a client's share
  counts an IPv6 /56 and the daily new-name limit a /48, and `fleetlayer-relay block-client <address or prefix>`
  shuts out the clients flooding a name rather than the name. A control plane recognises the connections it opened
  for the relay whatever address its listener is on, and still carries a connection from a relay that doesn't name
  the client.
