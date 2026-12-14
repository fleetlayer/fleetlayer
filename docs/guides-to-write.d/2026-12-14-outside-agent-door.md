## Connecting an assistant in another company's app to your fleet

- **What it is:** an outside agent (an assistant in another company's app, `kiwi@muse`) has to reach the control
  plane from the internet. Opening the whole control plane, or putting the agent's key in a URL, would expose far
  more than one agent needs. A key in a URL also ends up in proxy and tunnel logs.
- **How it was solved:** the control plane's door is an MCP server on its own listener (`door_listen`). Route one path
  of your tunnel to it (`/door/` to the door's port, nothing else), and check `/door/healthz` through the tunnel so the
  check covers the whole path. Hosted assistants with custom MCP connectors take a URL and an API key, sent as
  `Authorization: Bearer <key>`, which the person pastes into the app's secret field. Some apps ask for the whole
  header value instead: `Bearer`, a space, then the key. Only the proxies in `door_trusted_proxies` may name the
  client's address with `CF-Connecting-IP`. Behind a shared address, a limit on bad keys must never lock out the
  right key.
- **Where it lives now:** `docs/outside-agents.md` ("Open the door").
