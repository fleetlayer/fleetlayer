## Showing your web app inside a Chrome extension's side panel

**What it is:** putting a signed-in web app (here the Fleetlayer dashboard) in an iframe inside an extension page,
such as Chrome's side panel, without giving the extension a token of its own. Three things decide whether it works:
the app's framing policy, whether its sign-in cookie reaches the frame, and how the app knows it's framed.

**How it was solved:**
- **Framing:** `X-Frame-Options: DENY` blocks every frame, and `SAMEORIGIN` blocks the extension too. Drop the header
  and send `Content-Security-Policy: frame-ancestors chrome-extension://<extension id>`: that origin only, never `*`
  or a site, so no web page can frame the app's forms (clickjacking).
- **Cookies:** checked in a real Chromium, Chrome sends even `SameSite=Strict` cookies to a site framed in the
  extension's own page, and a form posted inside the frame carries the site's own `Origin`, so CSRF checks keep
  passing. A third-party site framing the same app gets neither.
- **Signing in:** a passkey ceremony inside a frame is fragile, so the framed sign-in page links to the real sign-in
  in a new tab and refreshes itself every few seconds; once the cookie exists, the frame continues by itself.
- **Knowing it's framed:** the browser's `Sec-Fetch-Dest: iframe` header on the request, so the server renders a
  compact layout (no sidebar) without a query parameter the page must carry around.
- **Gotcha:** Chrome's URL parser accepts a space in a host (`new URL("http://my dashboard")` is valid), so an address
  field needs its own hostname check before storing what the person typed.

**Where it lives now:** `plugins/dashboard/src/panel.rs`, `apps/chrome/src/ui/panel.tsx`, `docs/chrome.md`, and the
cookie check in `apps/chrome/tests/e2e.mjs`.
