## Staying signed in to a web app behind single sign-on

- **What it is:** a web app signed in through an OpenID Connect provider signs people out every time it restarts if
  it keeps its own sessions in memory, even though the provider still has them signed in for days. With a service
  that deploys every green commit, that's several times a day. Worse, a page's script that posts after the session
  has gone gets the app's redirect to sign in, the browser follows it to the provider (another origin), CORS blocks
  that, and `fetch` throws exactly as it does when the network is down: the page says "that didn't go through", and
  only a full reload sends the person to sign in. A live view's poll got an empty redirect with no `Location` and sat
  on "Reconnecting".
- **How it was solved:** the dashboard keeps its sessions in its state directory by a SHA-256 of the ID (the CSRF
  token is derived from the ID, so the file holds nothing a browser could present), sliding 12 hours on use, capped
  at the provider's own session length from the passkey's use. Requests from scripts (`Accept: application/json`, the
  live view's fragments) get a 401 with `signedOut: true` instead of a redirect. The page then saves every typed field
  in localStorage, does a top-level navigation through sign-in with `next=` the page, and restores them on return;
  an answer whose Send was pressed goes again only if the trip was a quick bounce and a hidden field naming the
  question's version still matches. One automatic trip per five minutes, else a "You're signed out" notice with a
  link: no loops.
- **Footguns:** a SameSite=Strict session cookie set on the provider's cross-site redirect back isn't sent with the
  next request, so the callback answers with a page that continues to `next` rather than a redirect. A re-sent
  answer must target the question as it was, or it answers a changed one. Kept drafts must be cleared on sign-out,
  or the next person on that browser sees them. A background keep-alive isn't needed once use slides the session: an
  open page's live view renews it.
- **Where it lives now:** `plugins/dashboard/src/session_store.rs`, `plugins/dashboard/src/web.rs` (`viewer`),
  `plugins/dashboard/web/dashboard.js` (`signin`), `scripts/screenshots/signin-return.mjs`, `docs/dashboard.md` ("Who
  sees what"). The guide: putting your own web services behind Fleetlayer's sign-in.
