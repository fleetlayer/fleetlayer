- **The Services page links services your own proxy routes.** It used to link only what a Fleetlayer gateway routes,
  so an AI auth hub behind a server's own ingress showed "no address yet". Now each plugin announces the address its
  config already gives (`base_url` for pages and the dashboard, `issuer` for sign-in), and the hub takes a new
  `address` setting, which defaults to its sign-in `base_url`. An admin can also give any service the fleet runs its
  address with a link of the same name, and remove that link again.
