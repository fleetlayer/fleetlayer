- **The forward-auth cookie never reaches an agent in your browser** (security, sc-12049). The sign-in service's
  forward-auth cookie is set on a domain every service behind forward-auth shares, so the browser sends it to hosts that
  aren't the fleet's own, and the browser's network events showed it to an agent browsing one of them: enough to get
  into those services as you from elsewhere. Now it's taken out of every request and response an agent sees (`Cookie`
  and `Set-Cookie` headers, raw header text, cookie lists), and an agent can't set or send it.
