- **Agents can't use pages that aren't on the web in your browser** (security, sc-12017). The shared browser's guard
  refused only the fleet's own web pages, so an agent could open Fleetlayer for Chrome's own page
  (`chrome-extension://…/panel.html`) and run script there with the extension's privileges: debugging any tab and
  reading every cookie, the fleet's own services' included. Now going or opening anywhere off the web (an extension's
  pages, `chrome://`, DevTools, `view-source:`, `file://`, `javascript:`) is refused, and a tab on such a page takes no
  input, script, snapshot, cookie or storage call until it's back on a web page. `allow_fleet_pages` doesn't lift
  it. The extension refuses its own pages to agents as well.
