- **Agents can't read or change the fleet's own cookies through your browser** (security, sc-12034). The shared
  browser's guard kept agents off the fleet's pages, but on any other tab the browser's cookie calls still answered
  with the dashboard's and sign-in service's session cookies, HttpOnly ones included. Now those answers leave the
  fleet's cookies out (everyone else's still come back, so `context.cookies()` works), setting or deleting a cookie
  for the fleet's hosts or clearing every cookie is refused, and so is reading or changing the fleet's storage by its
  origin.
