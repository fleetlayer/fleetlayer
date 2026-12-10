- **The forward-auth guide keeps the forward-auth cookie away from the service behind it.** The Caddy and nginx
  snippets take `__Secure-fleetlayer-fwd` out of the `Cookie` header once the sign-in service has checked it, keeping
  the service's own cookies. Traefik, which can only set or remove a whole header, gets a `no-cookies` step for
  services with no cookies of their own. A service that shows request headers in a page (a debug page, an error page)
  could otherwise show the cookie. If you use forward-auth, add the lines to your proxy's config.
