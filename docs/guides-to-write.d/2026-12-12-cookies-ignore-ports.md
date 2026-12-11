## A dev server on the dashboard's machine is refused in the shared browser

**What it is:** An agent opens its own dev server in the person's Chrome, say `http://10.0.0.5:4330`, and the browser
guard refuses it as "one of the fleet's own control pages", because the dashboard also answers on `10.0.0.5`.

**How it was solved:** It stays refused. Browsers keep cookies by host name and ignore the port, so a page on
`10.0.0.5:4330` is sent every cookie the dashboard set on `10.0.0.5`, the person's sign-in included. The agent
controls whatever serves that port, so allowing it would hand the agent the person's dashboard session. The way round
it is another name for the same machine, which gets a cookie store of its own: `10-0-0-5.nip.io` (public DNS that
answers with the address in the name), or a name in the person's own DNS. Vite and Astro check the Host header, so
the name goes in `server.allowedHosts`. Some routers refuse DNS answers that point at private addresses; there, a
browser on a build server works.

**Where it lives now:** the browser guide's "The fleet's own pages are off limits" and the fleetlayer-browser skill
(sc-12558). It belongs in a guide on letting agents test web apps in your own browser.
