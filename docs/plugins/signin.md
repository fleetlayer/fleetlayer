# Sign-in

`fleetlayer-signin` gives people one sign-in, with a passkey, for every web service your fleet runs: the Claude
sign-in hub, pages, and anything else that can sign people in with OpenID Connect (most self-hosted apps can). Who
may use which service comes from the same access policy as your agents, so adding someone, or taking their access
away, happens in one place.

Everything a company needs is built on the same service: single sign-on, teams, separate organisations, audit. How it
fits together, and why, is in [Sign-in and SSO](../sso.md).

SAML providers aren't supported yet.

## Set it up

1. **Make its token** on the control plane, and put it where the sign-in service can read it, readable by that user
   only:

   ```sh
   fleetlayer admin signin token > ~/.config/fleetlayer/signin-token
   chmod 600 ~/.config/fleetlayer/signin-token
   ```

   It may look up who belongs where, use invites, ask access checks and record sign-ins. It also reports a person's
   passkey use (which lets them change people on the dashboard for ten minutes), confirms an admin's passkey for a
   request ([below](#confirming-a-request-with-a-passkey)), adds someone an upstream provider vouches for as a member
   (`join`) and sets teams from a provider's groups. `fleetlayer admin signin revoke signin` stops it at once.

   A control plane whose approvals come only from people's device chains (`chain_approvals: true`, as on hosted control planes) takes
   no sign-in service: `signin token` refuses to make one, and a token made before is refused
   ([Device chains](../device-chains.md#control-planes-whose-approvals-come-only-from-chains)).

2. **Add the plugin** to a node of its own, under its own Unix user (or in a container), on an always-on machine,
   behind your HTTPS proxy. No agent may be able to read its folder or its token. Its signing keys are worth a
   sign-in as anyone, and the control plane takes its token's word for a passkey confirmation by any admin of any
   place ([below](#confirming-a-request-with-a-passkey)). So an agent that could read them could approve things as
   your admins:

   ```yaml
   plugins:
     - name: signin
       command: fleetlayer-signin
       grants: [reading.publish]   # the dashboard's Services tab lists the services that sign in here
       config:
         dir: ~/.local/state/fleetlayer/signin
         issuer: https://signin.example.com
         control_plane: https://control.example.com
         token_file: ~/.config/fleetlayer/signin-token
         listen: 127.0.0.1:7650
         clients:
           - name: hub
             redirect_uris: [https://hub.example.com/_/auth/callback]
             post_logout_redirect_uris: [https://hub.example.com/_/signed-out]
             backchannel_logout_uri: https://hub.example.com/_/auth/backchannel-logout
             secret_file: ~/.config/fleetlayer/signin-clients/hub
         heartbeat:
           url: https://status.example.com/api/v1/endpoints/signin/external
           token_file: ~/.config/fleetlayer/signin-heartbeat-token
   ```

3. **Invite yourself:** `fleetlayer admin invite add --handle you --role admin` prints a code. Open
   `https://signin.example.com/invite?code=<code>`, choose your name and make a passkey on your device.

4. **Let people in to each service.** Admins can sign in to every service from the start. Anyone else needs a rule
   in your policy for the services they use:

   ```yaml
   allow:
     - who: "person:*"
       can: [sign_in]
       to: [service:pages]
   ```

## Managing people

People, invites and teams are managed on the [dashboard](../dashboard.md) (**People** and **Teams**): everyone with their
role, **Invite someone** (a link to send, which works once, for a week), making someone an admin, removing them, and
the teams. The sign-in service keeps only the pages that must be its own: signing in, accepting an invite, confirming a
request with a passkey, and "no access". Its signed-in page links admins to the dashboard when `dashboard:` is set.
Someone who has just joined from an invite lands on a welcome that links to
[What is Fleetlayer?](../what-is-fleetlayer.md), the page written for them, as does the invite page itself.

- Who can manage: the admins (`role: admin`). Anyone the policy gives `admin` on `service:dashboard` sees the people
  and teams, but only admins change them.
- Every change is made by the control plane, which checks again that it's that person's to make, and is recorded in
  the audit log as them.
- Every change, invites included, asks for the passkey again when it was last used more than ten minutes ago, so a
  browser left signed in can't make it. It counts only in the sign-in session that used it (signing in in another
  browser doesn't make this one fresh), and a held passkey ([below](#tokens-for-nodes)) never counts: signing in
  with one leaves the person unable to change people until they sign in with an approved one.
- The last admin can't be removed or made a member: make someone else an admin first.
- An admin can make 20 invites an hour.

## Signing in with Google Workspace, or another provider

A company's people can sign in with their work account instead of a passkey:

```yaml
upstreams:
  - name: acme-google
    kind: google                  # Google Workspace
    domain: acme.example          # only accounts in this Workspace, with a verified email there
    tenant: acme                  # the place it signs people in for
    client_id: "…apps.googleusercontent.com"
    client_secret_file: ~/.config/fleetlayer/signin-upstreams/acme-google
    join: {role: member}          # optional: anyone from the domain joins as a member on first sign-in
  - name: okta
    kind: oidc                    # any OpenID Connect provider
    issuer: https://example.okta.com
    tenant: acme
    client_id: "…"
    client_secret_file: ~/.config/fleetlayer/signin-upstreams/okta
    domain: acme.example          # optional for oidc: only verified emails at this domain
```

`join` is refused on an upstream with no `domain`, unless you write `join: {role: member, anyone_it_vouches_for:
true}`: on a public provider that would let in anyone on the internet.

- **The provider's side:** an OAuth client for a web application, with the return address
  `https://signin.example.com/upstream/<name>/callback`. For Google: Google Cloud console, APIs & Services,
  Credentials, Create OAuth client ID, Web application; an Internal consent screen keeps it to the Workspace.
- The sign-in page offers **Continue with Google**, and the invite page **Join with Google**.
- **Google's account chooser** shows only the Workspace's accounts, and always shows, even to someone signed in to
  one account already: a `google` upstream asks with `hd=<domain>` and `prompt=select_account`. That's a hint to
  Google only; the `hd` claim and the verified email, checked when Google sends them back, are what keep other
  accounts out.
- **A refused sign-in** (an account outside the domain, an email not verified) is logged as one line with the
  upstream's name and the reason, never anything from the token: `refused a sign-in through acme-google: this
  account isn't in acme.example`.
- **Linking:** the first time, by an invite opened with "Join with Google", by `join` for someone from the domain,
  or by the person themselves from [Linked accounts](#linked-accounts) when they already sign in with a passkey. After
  that, by the account's issuer and subject. Never by email, which can change hands.
- **One place only:** signing in with Acme's Google gives tokens for Acme. Someone who's also in another place signs
  in with their passkey for that one.

### Groups as teams

A provider's groups can put people in your teams, so access follows the groups you already manage:

```yaml
upstreams:
  - name: acme-google
    kind: google
    # … as above, then:
    teams:
      service_account_file: ~/.config/fleetlayer/signin-upstreams/acme-google-sa.json
      map:
        eng@acme.example: engineering
        leads@acme.example: [engineering, leads]
  - name: okta
    kind: oidc
    # … as above, then:
    teams_claim: groups           # the ID token claim listing someone's groups (the default)
    map:
      Engineering: engineering
```

- **Only mapped groups count**, and only into teams that already exist (make them on the dashboard's **Teams**
  page): a group that maps to a missing team is skipped and logged. Group names are matched ignoring case.
- **Teams an admin set are kept.** The provider's own memberships are replaced each time its groups are read. The
  dashboard's Teams tab (under People) marks them "from acme-google"; taking someone off one lasts until their groups are read again.
- **When groups are read:** at every sign-in through the provider. For Google Workspace, also every day for everyone
  linked to it: leaving a group reaches their teams within a day without a sign-in, and an account that's suspended
  or deleted loses its teams and is signed out everywhere. An OpenID Connect provider can only be read at a sign-in,
  so its teams lapse after `teams_expire_days` (30) without one: leaving a group there reaches teams at the next
  sign-in or at that expiry, whichever comes first.
- **Only direct members.** Someone in a group that's inside `eng@acme.example` isn't in it for this: map each group
  people are directly in.
- **If Google can't be read** (an outage, or the service account lost its access), people keep the teams from the last
  read for `teams_grace_hours` (24), then lose that provider's teams until a read works. Failing for over an hour, or
  no successful daily read for a day, fails `/healthz`.

For Google, the service account, once:

1. In the Google Cloud console, in any project of the Workspace: enable the **Admin SDK API**, then IAM & Admin,
   Service Accounts, create one, and under Keys, Add key, JSON. Put the file at `service_account_file`, readable by
   the sign-in service's user only.
2. In the Google Admin console: Account, Admin roles, create a role with the Admin API privileges **Groups: Read** and
   **Users: Read**, and assign it to the service account's email address.

   Or, with domain-wide delegation instead: Security, Access and data control, API controls, Domain-wide delegation,
   add the service account's client ID with the scopes
   `https://www.googleapis.com/auth/admin.directory.group.readonly` and
   `https://www.googleapis.com/auth/admin.directory.user.readonly`, and set `subject:` under `teams` to an admin's
   address for it to act as.

## Settings

| Setting | What it is |
|---|---|
| `dir` | All its state: `people.json` (passkeys), `keys/` (the token-signing keys), `sessions.json`, `logouts.json` (sign-outs still to deliver), `revocations.json` (people signed out by `signout`). Made readable by this user only. |
| `issuer` | The address people and services use. https, except on this machine (`http://signin.localhost:7680`). |
| `passkey_domain` | What passkeys are made for. Leave it out: it's the issuer's own domain (`example.com` for `signin.home.example.com`), so sign-in can move anywhere under it. |
| `control_plane`, `token_file` | The control plane's address and the token from step 1. On one machine, use `http://127.0.0.1:<port>`: a server often can't resolve `*.localhost` names the way a browser does. |
| `listen` | Where it listens, behind your proxy. |
| `trusted_proxies` | How many proxies in front add to X-Forwarded-For: set 1 behind a reverse proxy (Traefik, Caddy, nginx). It decides the client's address for the per-address limits and the address security emails name. Default 0, each connection's own address, since with nothing in front the header is whatever the client wrote. Leave it at 0 behind a proxy and every client shares the proxy's address. |
| `clients` | Each service that signs people in: `name` (as in the policy, `service:<name>`), its exact `redirect_uris`, a `secret_file` for a service that keeps a secret (leave it out for one that can't, such as an app in a browser), `post_logout_redirect_uris`, `backchannel_logout_uri`, where it's told someone signed out (below), and `device: true` for an app on a person's own device (below). |
| `upstreams` | Providers people may sign in with (above): `name`, `kind` (`google` or `oidc`), `issuer` (oidc), `domain` (required for google), `label`, `tenant`, `client_id`, `client_secret_file`, `join`; groups as teams: `teams` (google: `service_account_file`, `map`, `subject`), `teams_claim` and `map` (oidc), `teams_grace_hours`, `teams_expire_days`. |
| `previous_issuers` | Addresses it had before, still pointed at it while services are repointed (below). |
| `forward_auth` | `cookie_domain` and `hosts` (`host`, `service`, `tenant`), for services behind a proxy's forward-auth (above). |
| `stepup_return_origins` | Origins, such as `https://deck.example.com`, that a passkey confirmation may send the browser back to, besides the sign-in service's own and its clients' (below). |
| `dashboard` | The [dashboard](../dashboard.md)'s address (`https://dashboard.example.com`): the signed-in page sends admins there to manage people, invites and teams. |
| `fleet` | The fleet's address as people type it into the phone app: the control plane's public `https://` address. With a `device: true` client, the signed-in page (where someone lands after accepting an invite) tells them to install the app, type this address and sign in with the passkey they just made, with an **Open in the Fleetlayer app** button and a QR code that open the app (0.2.1 or later) on this fleet, filled in. Without it, the page says to ask whoever invited them for the address. |
| `heartbeat` | Pushed every five minutes; it fails when `/healthz` would. |
| `workload` | `audiences`, each a `name` and a `lifetime` in seconds (30 to 900, default 300): short-lived tokens about a node, for OpenBao's JWT login ([OpenBao with Fleetlayer](../guides/openbao.md)). `admins` (`[{tenant, person}]`) and `device_callbacks`, both below. `untrusted_control_plane`: whether to take the control plane's word for nodes' keys on the list of nodes waiting (below). By default it's untrusted when `control_plane` is a hosted cell's address (under fleetlayer.cloud) or can't be read, and trusted otherwise; set `true` or `false` to choose. An audience may not be a client's name. |

## For a service

It's a standard OpenID Connect provider. Point the service at `https://signin.example.com/.well-known/openid-configuration`
with its client ID (the `name`) and secret.

- The authorization code flow, with PKCE (`S256`) required of every service, including ones with a secret.
- `max_age` is honoured: someone whose passkey is older than that many seconds (with ten seconds' slack, so `max_age=0`
  right after signing in doesn't loop) signs in with it again first, and the ID token's `auth_time` is when they last
  used it. The dashboard asks for it before changing people.
- Before a service gets a code, the person's access to it is checked (`sign_in` on `service:<name>`). Someone without
  it sees "You don't have access" and the reason, and the service gets nothing.
- The ID token (RS256, ten minutes) says who: `sub` (the person's ID, never reused), `name`,
  `preferred_username`, `fleetlayer.dev/tenant`, `fleetlayer.dev/principal`, `fleetlayer.dev/role`,
  `fleetlayer.dev/teams`, and `groups` for services that map a claim to their own groups.
- **Email:** a service that asks for the `email` scope gets `email` and `email_verified: true` when the person has an
  address someone vouched for. Many apps need one: some to sign anyone in at all, others to allow only addresses at
  your domain. The address comes from one of two places:
  - **An operator set it** on the control plane: `fleetlayer admin person email <person id> <address>`
    (`fleetlayer admin person list` shows the IDs; `--clear` removes it). The address is trusted as verified, so
    set only one you know is theirs. It's what a passkey-only account needs, and it comes first.
  - **A provider verified it**: the address from the person's last sign-in through a linked upstream, if it said
    `email_verified`.

  If neither applies, no email is given. An address nobody vouched for never is, and nothing signs anyone in by
  email.
- A worked example, [pages](pages.md): the client in the sign-in settings is

  ```yaml
  - name: pages
    redirect_uris: [https://pages.example.com/_/auth/callback]
    post_logout_redirect_uris: [https://pages.example.com/_/signed-out]
    backchannel_logout_uri: https://pages.example.com/_/auth/backchannel-logout
    secret_file: ~/.config/fleetlayer/signin-clients/pages   # pages reads the same secret (its signin.secret_file)
  ```

  and the pages plugin gets the `access.check` grant, so it can ask which spaces each person may read.
- **Signing out:** give the service a `backchannel_logout_uri` and it's told, with an OpenID Connect back-channel
  logout token (`sid` and `sub`, signed like an ID token, `typ` `logout+jwt`), whenever a sign-in session it signed
  in through ends. Pages and the hub take them at `/_/auth/backchannel-logout`. A service that checks them itself
  must check the signature, `iss`, `aud`, an `iat` within a few minutes, the `events` claim, that there's no `nonce`,
  and that it hasn't seen the `jti` before.
- The token never says what someone may do. For anything finer, a Fleetlayer plugin asks its node
  (`_fleetlayer.dev/access/check`), and any other service asks `POST /api/check` with its client ID and secret, about
  its own `service:<name>` only.

## An app on a person's own device

A phone app signs its person in like any service (the code flow with PKCE), in the system's sign-in sheet, and gets
one more thing in the token response: a device token for the control plane (`fleetlayer_device_token`, with
`fleetlayer_device_id`), which acts as that person only and lasts until the device is removed
([protocol](../protocol.md), section 4). Register the app as a client with `device: true`.

Fleetlayer's own phone app needs no entry: the service always offers it as the client `mobile` (label "Fleetlayer
app", `device: true`, coming back to `ai.fleetlayer.mobile:/signin`). List a client named `mobile` yourself only to
change it, a label say, and yours takes its place whole.

Set `fleet:` to the control plane's public address too: someone who has just accepted an invite is then told, on the
page they land on, to install the app and type that address. It asks the control plane's `/healthz` how phones reach
it first. Through Fleetlayer's [relay](../relay.md), the link and the QR code carry the control plane's key (its pin),
so the app can check it's talking to your control plane. If the control plane doesn't report a pin, the page leaves
out the address and the link: it points them to the dashboard (`dashboard:`) and tells them whoever invited them can
connect the fleet with Tailscale. When the control plane doesn't answer, the page names no address either. Point `control_plane` at the control plane itself, never at its relay address: through a relay you
run yourself, the page trusts what the control plane's `/healthz` says about the relay, and at the relay's name
that answer could come from whoever holds a certificate for it.

Everyone may sign in from it by default: the device acts as its person only, so it opens nothing they couldn't
reach already. To keep someone out of the app, deny it:

```yaml
deny:
  - who: "person:guest"
    can: [sign_in]
    to: [service:mobile]
```

`label` is what its sign-in page calls it ("Fleetlayer app on this device will act as you"); without one, its name.

- It is a public client: no `secret_file`. PKCE keeps a code from being used by anyone but the app that asked for
  it.
- The person always says yes first, with their passkey: any app can open the sign-in address, so no code is handed
  over without it. The page takes one passkey and goes back to the app. Signed out, it's "Sign in with a passkey",
  which signs them in and is their yes. Signed in, it's "Add this device?", naming who they're signed in as (and
  the place, when they're in several and the app asked for one) with a link to sign out and use another account; its
  button takes their passkey for the yes. Someone already signed in whom the policy doesn't let use the app sees "No access" first, never
  a passkey prompt that would end there. The yes is good for that request only (the client, return address, challenge
  and tenant), for about a minute, and until the next passkey used in that session.
- Its return address may be the app's own scheme, in reverse-domain form with a path and nothing else
  (`ai.example.app:/signin`), or an https address the app has claimed (a universal link), which no other app can
  take. Every other address stays https.
- It always takes the person's own passkey, used for that yes on that page, whatever `max_age` it asks for: someone
  signed in a minute ago, or through another provider, still uses their passkey before a device gets a token that
  lasts, so an agent driving their browser can't add a device on the back of a recent sign-in.
- The app may send `device_label` with its token request (`Sam's iPhone`): what the person sees the device listed
  as. Without one it is `Phone`.
- An app that approves requests (Fleetlayer Approve on a Mac) may send its approver keys with the sign-in:
  `fleetlayer_approver_sign` and `fleetlayer_approver_read` on `/authorize`, each base64 of a P-256 public key. The
  page then shows their two fingerprints, worked out here from the keys, with "They match: add this device with your
  passkey" and "They don't match" (back to the app with `error=access_denied`). That one passkey is also the person's
  step-up and "they match" for the key: when the app trades its code, the device is added, enrols the key with its
  new token, and the key is confirmed and pinned here. The token response carries `fleetlayer_approver: {id,
  request, fleet, active, waiting}` (`waiting: "vouch"` while another of the person's devices must say yes). Keys
  that aren't both there and both keys, or that a service other than a device sends, are refused with
  `invalid_request`. If enrolling fails, the device is still added and the app enrols its key the usual way
  ([Approvals](../approvals.md)).
- Who may sign in from it is the policy's `sign_in` on `service:<its name>`, as for any service; for `service:mobile`, everyone by default. A device is added only
  for the control plane's own tenant: signing in for another one is refused before any code.
- A label longer than 60 characters is cut. If the control plane can't be reached when the app trades its code, the
  token request answers 503 `temporarily_unavailable` and the app starts again.
- Signing out here doesn't remove the device: the person removes it from another device, or an admin does
  (`fleetlayer admin device remove <id>`).
- The app needs only the control plane's address: set `signin: https://<this service's address>` in the control
  control plane's `control.yaml`, and the app reads it from `/.well-known/fleetlayer` there. Without the setting, the person
  types this service's address into the app too.

## Services that can't sign people in themselves: forward-auth

For a service with no OpenID Connect support, the reverse proxy in front of it asks the sign-in service about every
request (`GET /forward-auth`), and lets it through only when the person may use it:

```yaml
forward_auth:
  cookie_domain: example.com          # the sign-in service and every host below are under it
  hosts:
    - host: grafana.example.com
      service: grafana                # as in the policy: sign_in on service:grafana
      tenant: acme
```

- **Signed in and allowed:** the request goes through with `X-Fleetlayer-Person` and `X-Forwarded-User` (the
  person's handle), `X-Fleetlayer-Tenant` and `X-Fleetlayer-Teams` (comma-separated, cut at 2 KB), for the service to
  trust.
- **Not signed in:** sent to sign in, then back to the page they asked for (only ever to a host in this list).
- **Not allowed:** "You're not allowed to use grafana."
- **Signing out**, signing out everywhere and the `signout` command end forward-auth at once. Access is checked again
  at most a minute later, so removing someone, or a rule, takes up to a minute to reach forward-auth.
- **The cookie** (`__Secure-fleetlayer-fwd`) is set on `cookie_domain`, so every host under it receives it. It's only
  an opaque ID and can't sign anyone in to a service through OpenID Connect, but a host under that domain run by
  someone else could replay it to your forward-auth hosts: pick a domain whose subdomains are all yours.

**The proxy** must remove any `X-Fleetlayer-*` and `X-Forwarded-User` headers a browser sends, on every site it
serves, not only the protected ones, or a browser could claim to be anyone. `/forward-auth` is best reachable only
from the proxy; nothing breaks if it isn't (it answers only about the caller's own cookie).

**The forward-auth cookie stays with the proxy.** Once `/forward-auth` has checked it, the proxy takes it out of the
`Cookie` header it sends on, keeping the service's own cookies. A service that shows request headers in a page (a
debug or "who am I" page, an error page that dumps them) would otherwise put the cookie in the page, where anyone or
anything reading it could replay it to your other forward-auth hosts. The snippets below do it for Caddy and nginx;
Traefik can't edit one cookie out of the header without a plugin.

Caddy (`route` keeps the order: the headers go before `forward_auth` copies its own in):

```caddyfile
(strip_identity) {
	request_header -X-Fleetlayer-Person
	request_header -X-Fleetlayer-Tenant
	request_header -X-Fleetlayer-Teams
	request_header -X-Forwarded-User
}

grafana.example.com {
	@no_cookies header_regexp Cookie ^$
	route {
		import strip_identity
		forward_auth 127.0.0.1:7650 {
			uri /forward-auth
			copy_headers X-Fleetlayer-Person X-Fleetlayer-Tenant X-Fleetlayer-Teams X-Forwarded-User
		}
		# The forward-auth cookie, checked above, isn't sent on: the service keeps its own cookies.
		request_header Cookie "(^|; *)(__Secure-)?fleetlayer-fwd=[^;]*" ""
		request_header Cookie "^; *" ""
		request_header @no_cookies -Cookie
		reverse_proxy 127.0.0.1:3000
	}
}

other.example.com {
	route {
		import strip_identity
		reverse_proxy 127.0.0.1:4000
	}
}
```

Traefik (strip first, then check, then clear the cookies):

```yaml
http:
  middlewares:
    strip-identity:
      headers:
        customRequestHeaders:
          X-Fleetlayer-Person: ""
          X-Fleetlayer-Tenant: ""
          X-Fleetlayer-Teams: ""
          X-Forwarded-User: ""
    fleetlayer:
      forwardAuth:
        address: http://127.0.0.1:7650/forward-auth
        authResponseHeaders: [X-Fleetlayer-Person, X-Fleetlayer-Tenant, X-Fleetlayer-Teams, X-Forwarded-User]
    no-cookies:
      headers:
        customRequestHeaders:
          Cookie: ""
  routers:
    grafana:
      rule: Host(`grafana.example.com`)
      middlewares: [strip-identity, fleetlayer, no-cookies]
      service: grafana
```

Traefik's headers can only set or remove a whole header, so `no-cookies` sends the service no cookies at all. Use
it for a service that keeps no cookies of its own (the person's identity comes in the `X-Fleetlayer-*` headers). A
service that needs its own cookies goes without `no-cookies`, and then mustn't show request headers in its pages.

nginx (`auth_request` can't pass a redirect on, so the sign-in service answers 401 with where to go):

```nginx
# In the http block: the Cookie header without the forward-auth cookie. A map takes out one match, so it runs twice:
# another host under cookie_domain could plant a second fleetlayer-fwd cookie that sorts first.
map $http_cookie $fl_cookie_once {
    default $http_cookie;
    "~^(?:__Secure-)?fleetlayer-fwd=[^;]*(?:; *)?(?<rest>.*)$" $rest;
    "~^(?<before>.*?); *(?:__Secure-)?fleetlayer-fwd=[^;]*(?<after>.*)$" $before$after;
}
map $fl_cookie_once $fl_cookie {
    default $fl_cookie_once;
    "~^(?:__Secure-)?fleetlayer-fwd=[^;]*(?:; *)?(?<rest>.*)$" $rest;
    "~^(?<before>.*?); *(?:__Secure-)?fleetlayer-fwd=[^;]*(?<after>.*)$" $before$after;
}
# Still one left (more than two were planted): no cookies at all, as Traefik's no-cookies does.
map $fl_cookie $fl_cookie_safe {
    default $fl_cookie;
    "~(^|; *)(__Secure-)?fleetlayer-fwd=" "";
}

location = /_fleetlayer/auth {
    internal;
    proxy_pass http://127.0.0.1:7650/forward-auth;
    proxy_pass_request_body off;
    proxy_set_header Content-Length "";
    proxy_set_header X-Original-URL $scheme://$http_host$request_uri;
}

location / {
    auth_request /_fleetlayer/auth;
    auth_request_set $fl_signin $upstream_http_location;
    auth_request_set $fl_person $upstream_http_x_fleetlayer_person;
    auth_request_set $fl_tenant $upstream_http_x_fleetlayer_tenant;
    auth_request_set $fl_teams $upstream_http_x_fleetlayer_teams;
    error_page 401 =302 $fl_signin;
    # Set on every request, so a browser's own values never get through.
    proxy_set_header X-Fleetlayer-Person $fl_person;
    proxy_set_header X-Forwarded-User $fl_person;
    proxy_set_header X-Fleetlayer-Tenant $fl_tenant;
    proxy_set_header X-Fleetlayer-Teams $fl_teams;
    # The service gets its own cookies, never the forward-auth one (auth_request still sees it).
    proxy_set_header Cookie $fl_cookie_safe;
    proxy_pass http://127.0.0.1:3000;
}
```

On nginx's other sites, `proxy_set_header X-Fleetlayer-Person "";` (and the same for the other three) removes them.

## Confirming a request with a passkey

A Fleetlayer phone app that needs the person's passkey again (sharing a session for chat, which counts only a
passkey from the app's own sign-in session) opens `/login?return=ai.fleetlayer.mobile:/<path>` in the system sign-in
sheet. After the passkey, the sheet goes back to exactly that address: only the app's own scheme with a plain path is
allowed (no host, query or fragment), and nothing is added to it. What the passkey did is recorded at the sign-in
service and the control plane, and the app asks the control plane, never the address.

Some requests need the person who approves them to confirm with a passkey there and then. Being signed in isn't
enough. Opening an admin window is one ([The admin window](../guides/admin-window.md)). The control plane asks for
it, and the link that comes with the request opens
`https://signin.example.com/stepup?tenant=<place>&approval=<id>&return=<where to go after>`:

- The page shows the request: who asks, what for and on what. If it was decided already, or there's no such request,
  it says so and has no button.
- **Confirm with your passkey** runs a new passkey check, with a fresh challenge and user verification (a fingerprint,
  face or PIN, not only a touch). The passkey must be the signed-in person's own.
- Then the sign-in service tells the control plane, over its token, that this person just confirmed this request.
  The control plane keeps that for five minutes, uses it once, and accepts the approval only from that person, and
  only if they're an admin of the place. It records it in the audit log (`signin.stepup`).
- Afterwards the browser goes to `return` only if it's a path on the sign-in service, or an address at one of three
  origins: its own, a client's (from its `redirect_uris`), or one in `stepup_return_origins`. Anywhere else, the page
  says "you can close this tab", so the link can't be used to send someone to another site.

## Your passkeys

Each person manages their own passkeys at `/account/passkeys` (Your passkeys, on the signed-in page): each passkey's
name, when it was added and last used, and which one signed in this browser. A new passkey is named after the
device it was made on ("Chrome on Mac"); one made before passkeys had names shows as "Passkey" until it's renamed.
Renaming and removing happen in the passkey's own row (a field to edit, a confirmation to accept), with no browser
pop-ups. Back to your account, at the bottom, returns to the account page.

- **Adding a passkey** takes two passkey steps. First, a passkey they have now, given for adding. Then the new one's
  registration.
- **Removing one** takes a passkey given for removing that one. The last passkey can't be removed. Removing one signs
  out every browser it last signed in, with logouts to the services those signed in to. The page offers Sign out
  everywhere beside it.
- **Renaming** needs only the signed-in browser: a name is a label (at most 60 characters), shown on the page and in
  emails.

A passkey given for a change is a fresh WebAuthn check with user verification. Its challenge is bound to this browser's
session, the action and, for a removal, the passkey being removed. It's good once, for two minutes. A signed-in browser
alone, or a cookie copied from one, can't add a passkey or remove one. Every change comes only from the service's own
page (its Origin), and adds and removals are recorded as `passkey_added` and `passkey_removed`, with the browser's address
and device. They reach the [`security` channel](../events.md#security-security) and the person's email. A person signed
in through an upstream provider sees the list but changes it only after signing in with a passkey.

## Linked accounts

Someone who signs in with a passkey links their own account at a configured provider at `/account/links` (Linked
accounts, on the signed-in page, shown when there's an upstream), so they can use "Continue with Google" too without
an admin's invite.

- **Linking** takes a passkey given for linking at that provider (as for adding a passkey: fresh, bound to this
  browser's session, good once for two minutes), from a passkey that isn't held for the operator's approval. Then the
  provider's sign-in, which must come back to the same browser session, still signed in with that passkey, within ten
  minutes. The provider's answer gets the same checks as a sign-in (the domain, `hd`, a verified email).
- **A link is refused** when that account is linked to anyone here already (someone else isn't named), when the person
  has an account at that provider linked already (one per provider), or when they aren't a member of the tenant the
  provider signs in for.
- **Unlinking** takes a passkey given for unlinking that account, from a passkey that isn't held, and is refused if it
  would leave the person no way to sign in. It signs out the browsers that came through that provider. Unlink first
  asks in the account's row, as Remove does for a passkey, and the passkey prompt comes after "Unlink account".
- Both are recorded as `upstream_linked` and `upstream_unlinked` in each of the person's tenants, with the browser's
  address and device, and reach the [`security` channel](../events.md#security-security) and the person's email.

## Signing out

- **Signing out** of a service, or on the sign-in page, ends the sign-in session and tells every service that
  session signed in to (those with a `backchannel_logout_uri`), so they end theirs too.
- **Sign out everywhere**, on the sign-in page, ends every session the person has, on every browser, tells every
  service each signed in to, and has the control plane remove every device of theirs (the phone and Mac apps), which
  then show they're signed out, and their approver keys. A code not yet exchanged for tokens gives nothing after it.
  Removing a passkey does the same for the devices its sessions added. If the control plane can't be reached, that
  waits in `logouts.json` and is retried until it answers; one waiting more than an hour is a problem in `/healthz`.
- **For an account that may be in someone else's hands**, the operator runs, on the sign-in machine as its user:

  ```sh
  fleetlayer-signin signout --dir ~/.local/state/fleetlayer/signin --person p_…
  ```

  The running service signs them out everywhere within seconds, their devices included. Signing in again afterwards works, so also take the
  passkey or the upstream account away from whoever has it ([Managing people](#managing-people)).
- **How long things last after that:** there are no refresh tokens. Access tokens last ten minutes and are dropped at
  once by signing out everywhere. ID tokens last ten minutes. A service's own session lasts until its logout
  arrives, or its own limit (pages and the hub: 12 hours).
- **A service that's down** gets its logout when it's back: they wait in `logouts.json` and are retried, backing off
  to once an hour, until delivered or the session would have expired anyway. One undelivered for more than an hour
  fails `/healthz`, because a sign-out that never arrives leaves someone signed in.

## Keys

The token-signing key is replaced every 90 days on its own. The previous key stays in the JWKS for two weeks, so
tokens it signed still verify, then it's deleted. Services fetch the JWKS again when a token names a key they don't
have, so nothing changes for them.

If the key may have leaked, replace it now and take the old one out at once:

```sh
fleetlayer-signin keys rotate --dir ~/.local/state/fleetlayer/signin --drop-previous
```

The running service uses the new key within a minute. Every token the old key signed stops verifying, so services
whose sessions check the token again send people to sign in; sessions they already hold carry on until they end
(sign everyone out with `signout` too, if that matters). Without `--drop-previous` it's an ordinary early rotation.

## Tokens for nodes

With `workload:` set, the sign-in service also vouches for nodes, so they can log in to OpenBao (or anything that
trusts a JWT issuer) without a stored token ([OpenBao with Fleetlayer](../guides/openbao.md)):

- `POST /workload/enrol`: a node asks for its Ed25519 key to be trusted (signed by that key; at most 10 a minute from
  one address and 5 for one node name, 200 waiting). A node with a sign-in service asks by itself while its key isn't
  confirmed, every ten minutes, so it stays waiting until an admin gets to it; `fleetlayer identity enrol` asks at once
  and prints the link. An admin confirms it on `/workload/confirm`, seeing the node's name, the key's fingerprint and the node's owner (a person,
  shown by handle and recorded by ID, which no one else can take later; a team; the whole organisation; or nobody: the
  admins'), with this service's own passkey used after the node asked and within ten minutes (never a sign-in through
  an upstream provider). The owner is the one the control plane names, and it's recorded only as shown: if it changed
  while the page was open, confirming is refused. Never the admin who confirms, who may be setting up someone else's
  machine. A team is recorded by its name, so a team deleted and made again under the same name owns its machines
  again. A handover is confirmed the same way (`fleetlayer identity enrol` again once the control plane names the new
  owner), and the newer confirmation wins. It's recorded in the tenant's audit log (`workload_key_confirmed`, with the
  owner). Confirmed keys are kept in `workload/nodes.json`, each bound to the node's enrolment at the control plane:
  enrolled again, or removed, and the key is dropped. An enrolment waiting for its admin is kept in
  `workload/enrolling.json` (by its code's hash, never the code), so a restart or an update doesn't break a confirm
  link someone is about to open; it lapses 30 minutes after the node last asked, and a day after it was first made however often the node asks, so nobody can hold the 200 places for good. A node whose request is refused (the list full, too many asks) says so in its health at once, since no admin will see it waiting.
- `/workload/confirm` with no code: every node waiting in the fleets you administer, to confirm many with one passkey
  sign-in (sc-11680). Nobody compares twenty fingerprints by hand, so each request's key is checked against the key
  the node proved it holds on its link to the control plane, the same key: the ones that match are ticked. One with
  another key on record, or none, or a key trusted for another node already, is listed unticked with why, to compare
  with `fleetlayer identity status` on it. A new key for a node whose key was confirmed before is never ticked: tick it
  only if you gave the node a new key. A name that isn't one of the fleet's nodes isn't listed (anyone can ask in any
  name), nor counted, since on a sign-in service several organisations share a count would tell how many machines
  wait in the others' fleets. Once the list is three-quarters full, the page says the waiting list is nearly full and new machines may be turned away, so a
  list filled with such requests can't hide that real nodes are turned away. The
  ticks take the control plane's word for each node's key, so they're there only when the sign-in service trusts it
  (`untrusted_control_plane:` under `workload:`, untrusted by default for a hosted plane): otherwise nothing comes
  ticked and the page shows nothing of the plane's view, so compare each fingerprint and tick the ones that match.
  Confirming the ticked ones checks each again: still waiting, asked before your passkey was used, still the fleet's,
  and with the owner shown; each is in the audit log as a single confirm is, with whether the page ticked it. At most
  500 at once.
- `/workload/owners`: the nodes confirmed before owners were recorded, each with the owner the control plane names
  for it now and a checkbox (an admin unchecks one whose owner is wrong and fixes the policy first), and one button that
  records the checked ones, with the same passkey step as a single confirm. Only the owner the
  page showed is recorded, only for a key still pinned without one, and only while the node's enrolment is the one its
  key was confirmed under: a node enrolled again since is listed under "Not here", to confirm on its own. Each is in
  the audit log (`workload_owner_recorded`). At most 500 at once.
- **A person's devices** (sc-10321), readers of the summaries her own machines encrypt for her
  ([summaries](summaries.md)). The phone signs its post-quantum age recipient (`age1pq1…`), with this service's issuer,
  the tenant, her ID and the time, using its approver key (the one she confirmed here, `/stepup`), and opens
  `/account/devices/add` with it. She confirms it there with this service's passkey within ten minutes of the phone
  signing it, seeing the phone's name and a short fingerprint of its key to compare with the app's. A new key from the
  same phone replaces its last one; ten devices at most. `/account/devices` lists hers, and an admin sees everyone's
  in their fleet, each with Remove (an admin can remove one, never add one). Adding and removing are in the audit log
  and on her security channel (`seal_key_added`, `seal_key_removed`). Her machines ask with a signed
  `POST /workload/devices` (purpose `devices`, `aud` her ID), answered only to a node whose owner, as recorded here, is
  her: `{owner, version, devices: [{recipient, name, at}]}`, `version` going up with every change. Everything else,
  an unknown node key included, gets the same 403. A device whose approver key the control plane says was removed
  is dropped; while one can't be checked (not active yet, her membership unclear, the control plane unreachable) the
  answer is a 503, so her nodes keep their last answer, never one without that phone. An add link works once: shown
  again after she removes or replaces that phone, it's refused. The app is sent back to `ai.fleetlayer.mobile://seal-key?status=added` (or `cancelled`); another app's
  scheme goes in `workload: device_callbacks: [<scheme>]`, which takes the place of the default. Kept in
  `workload/devices.json`.
- **The put form** (sc-10117), `/account/secrets` (the dashboard's Machines tab, under Fleet, links to it): a person puts a
  secret on one of her machines from a browser, signed in with this service's passkey. It lists the machines she owns
  (or the one `?node=` names) whose sealing-key binding is kept here, encrypts the put in the browser to those keys with
  typage (`/account/secrets/age.js`, built from `plugins/signin/age/` and pinned in the page by its hash; the page's
  scripts and requests stay on this site), and asks her passkey to sign it through WebAuthn.
  `POST /account/secrets/put` relays the encrypted copy, from this site's page only, to the control plane's
  `/v1/signin/secrets/put` with this service's token. Nodes check the assertion with
  `GET /workload/passkeys/<tenant>/<id>`: a passkey's public key (`{passkey, tenant, person, rpId, alg, key, e}`,
  ES256, EdDSA or RS256), served only for a passkey that counts here (its person's alone, not held) of a member of
  that tenant, as the control plane says at that moment; anything else is the same 404, and a 503 while the control
  control plane can't be asked; 60 a minute from one address. A form for a machine that isn't hers (a `?node=` link) says
  whose it is, and the page reports a put done only when the machine's receipt checks out in the browser. Whoever serves the form could read what's typed into it: this service, trusted already as the
  keeper of every passkey ([credentials](../credentials.md)).
- `/workload/nodes`: the trusted node keys in an admin's fleets, each with a button to stop trusting it
  (`workload_key_revoked`).
- **Who may.** Confirming a key, stopping trusting one, and approving an ask-each-time read need someone on this
  service's own list of the fleet's workload admins (`workload/admins.json`, read on every check) whom the control
  control plane also calls an admin of the fleet, with a passkey that isn't held (below). The control plane can take the
  right away, never give it: the list is checked for the person signed in here with this service's passkey (an answer
  from the control plane about anyone else is refused), and for the fleet by its exact ID (never a slug the control
  control plane names). The operator adds
  the first admin on this machine (`fleetlayer-signin admins add --dir <folder> --tenant <id> --person <id>`, which
  changes nothing and exits 0 for someone already listed; also `list [--json]` and `remove`), or lists them in the
  config (`workload: admins: [{tenant, person}]`), where they stay for as long as they're in the file. `/healthz`
  reports a problem while `workload:` is set and nobody is listed. A listed admin adds others (admins of the fleet in
  Fleetlayer) or takes them off on `/workload/admins` with this service's own passkey (`workload_admin_added`,
  `workload_admin_removed`), except the config's; someone always stays. A refusal tells an unlisted admin how to get
  on the list, never who is on it.
- **Passkeys an invite adds are held.** An invite is the control plane's word alone. A passkey registered through one
  for someone this service already knew (a recovery), or for anyone on a workload admin list (the config's included,
  so someone listed before they joined), signs in as usual but vouches for nothing an admin does here: confirming or
  revoking node keys, the admins page, step-up approvals and approver devices. A passkey added on the passkeys page
  with a held one is held too, a session signed in with a held passkey can't rename passkeys or remove one that isn't
  held, and a device signing in from such a session is added without its approver keys. The operator approves them
  on this machine once the person has said, outside Fleetlayer, that they added it: `fleetlayer-signin passkeys held
  --dir <folder>` lists them, with when and how each was added (its name is whoever added it's choice), and
  `fleetlayer-signin passkeys approve --dir <folder> --person <id> [--passkey <id>]` approves one (`--passkey` is
  needed when several wait). Approvals are kept in `workload/approved-passkeys.json`, read on every check, so no
  restart. A person's other passkeys are unaffected. The person's pages say why they're refused and what to ask for.
  Each use of a held passkey is reported to the control plane as held, so it doesn't count as a recent passkey there
  either (chat shares, changes to people and teams).
- **One credential ID is one passkey.** A passkey whose credential ID is registered here already, to anyone, is
  refused, and a passkey vouches only while it's the only one with its ID.
- **Approver devices** are pinned ("These match") only with the person's passkey used in the last ten minutes and
  not held; a match page reached without one can only say they don't match. A step-up page's fleet (named by slug or
  ID) must be one membership's alone, or nothing is shown.
- A token for OpenBao's ask-each-time items carries the person's approval, which the sign-in service checks itself.
  - It rebuilds the request's text from what the node signed and compares it with the approval the control plane
    holds.
  - It accepts a device's signature only with a key it pinned when the person said the fingerprints match: the
    passkey on the enrolment's step-up page, whose button says so. Kept in `workload/approvers.json`. That page works out the fingerprints from the keys themselves, and pins
    the key it showed, never one the control plane names afterwards; a key ID pinned once keeps its key.
  - It accepts a passkey yes only if the person gave it on this service's own confirmation page, which names the fleet
    (its name and tenant ID) and recorded exactly what it showed them (`workload/stepups.json`, kept a day). If the
    request reads differently by the time the passkey is in, nothing is confirmed.
  - The person must be an admin of the fleet, and their yes recent (five minutes).
  - One token per approval, ever (`workload/used-approvals.json`), lasting 30 seconds.
- `POST /workload/token`: a form (`request`, `signature`; never a query string) signed by a confirmed key, fresh for
  a minute and never reused. It gets a `workload+jwt` for a configured audience, after the control plane has said it
  doesn't refuse the node (`read` on `service:workload/<audience>` as `-@<node>`, and the node still enrolled). It
  fails closed when the control plane can't be asked.
- `GET /workload/jwks`: the keys those tokens are signed with, kept apart from the ID-token keys in `workload/keys/`
  and rotated the same way. Discovery names it as `fleetlayer_workload_jwks_uri`.
- `GET /workload/approver_keys/<key ID>`: an approver key its person confirmed here (the enrolment's step-up page), as pinned:
  `{key, tenant, person, signKey}`, or 404. A node checks an approved change to its person's own instruction file
  against this, never against the control plane's copy ([Your own file](../guides/agent-instructions.md#your-own-file)).

- `POST /workload/messages_keys` (JSON `{body, sig}`, base64url): a phone's messages key (sc-10486), which signs what its
  person says without a prompt. `body` is `{v: 1, issuer, tenant, person, approverKey, messagesKey, at}`, signed by the
  phone's approver key under `fleetlayer-messages-key/device/1\0`. Kept when that approver key counts here for the same
  tenant and person, the vouch was signed in the last ten minutes, and the messages key is a P-256 key of its own;
  a newer vouch from the same approver key replaces the last (a reinstall). Each one is told on the person's security
  channel (`messages_key_set`). Ten a minute per address.
- `GET /workload/messages_keys/<approver key ID>`: that phone's messages key while its approver key counts,
  `{key, tenant, person, messagesKey, body, sig}`, with the vouch exactly as the phone sent it, so a node checks the
  signature itself; 404 otherwise. It goes for good with its approver key. `/workload/approver_keys` never returns
  it, so nothing that takes an approver key can take a messages key.
- `POST /workload/whoami`: a form signed by a confirmed key (purpose `whoami`), fresh and never reused: `{tenant,
  node}` the key is pinned for. A node signs its bindings for that tenant and looks other nodes up in it, never taking
  the control plane's word for its tenant.
- `POST /workload/owner`: a form signed by a confirmed key (purpose `owner`, `aud` the node asked about), fresh and
  never reused: `{node, pinned, owner, ownerAt}`, that node's owner as an admin confirmed it here, for nodes of the
  asker's own tenant only (another tenant's node reads `pinned: false`). Nodes take a node's owner only from here,
  never from the control plane: it decides whose machines may read a person's encrypted summaries and who may put a
  secret onto a machine.
- `POST /workload/node_keys`: a node's binding of its sealing keys (form `binding`, `signature`): its tenant, name and
  age X25519 and post-quantum public keys, signed with its confirmed workload key, for the tenant and node that key is
  pinned for. Kept, the newest per key (an older or equal one, or one dated more than five minutes ahead, is refused),
  in `workload/pins.json`; at most 10 a minute from one address.
- `GET /workload/node_keys/<tenant>/<node>`: that node's binding in that tenant, with the workload key a person
  confirmed: `{binding: {tenant, node, kid, publicKey, binding, signature} | null}`. Other nodes in the tenant check a
  node's sealing keys against it once, when they first pin them, so a key the control plane swapped in can't pass
  ([Post-quantum sealing](../credentials.md#post-quantum-sealing)).

A workload key is confirmed for one tenant: confirming a key already pinned in another tenant is refused.

Tokens are never written to its log.


### Which nodes to confirm

Confirm every node that has a sign-in service (`identity:` in its node.yaml): build boxes and service nodes alike.
A node whose key isn't confirmed:

- gets no tokens from the sign-in service (OpenBao);
- isn't anchored by the other nodes, and anchors none itself: its own lookups are refused;
- has no owner on record, so summaries sealed for an owner's machines (`same_owner`) leave it out;
- can't be named or read once names, summaries or transcripts are sealed ([envelopes](../envelopes.md));
- on a control plane you don't trust, gets and sends no secrets at all.

It still links, runs sessions and takes messages by name, and on a control plane you trust it still gets and sends
sealed bundles after its post-quantum check.

Why every node, rather than only those that need it today: sealing and owners are switches for the whole fleet, and
a node left out fails quietly the day one is turned on (a send by sealed name refused, a machine missing from a
summary). Confirming one more costs a tick on `/workload/confirm`. A node that shouldn't take part has no `identity:`
in its node.yaml: it never asks, and nothing on it reports a missing confirmation. One that has a sign-in service and
waits for more than two hours says so in its health, with the page's link.

## Keep it running

- **Monitoring:** `GET /healthz` is 200 while the folder can be written, the control plane answers, the key can be
  rotated, and no sign-out has waited more than an hour; otherwise it's 503 with the reasons. The heartbeat says the
  same every five minutes.
- **Back it up:** losing the folder means everyone makes new passkeys and every service gets a new secret. Back up
  `people.json` and `keys/`. Sessions can be lost: people sign in again. Losing `logouts.json` loses sign-outs not yet
  delivered.
- **Move it:** stop it, copy the folder and its settings, start it on the other machine and point the address there.
  The key and the passkeys move with the folder, so tokens services hold stay valid and passkeys keep working.
- **Change its address:** passkeys keep working anywhere under the passkey domain. Set the new `issuer`, and put the
  old address in `previous_issuers` with the old name still pointing at the service: there, the JWKS is served as
  is, and everything else is redirected to the same path at the new issuer (only ever there). Then change the issuer
  in every service's settings (the hub's and pages' `signin.issuer`) before turning the old name off: a service
  won't follow a redirect when it posts a code to the token endpoint, and new tokens name the new issuer. Your proxy
  must pass the request's `Host` on (Caddy does; nginx needs `proxy_set_header Host $host`). Sessions on the old
  address end: people sign in again.
- **On this machine only** (`localhost`, or a machine's name with no domain of yours), the invite page warns that
  passkeys made there stop working if sign-in moves. Use a domain you own to avoid that.
- **Trying the pages out:** `fleetlayer-signin demo [--listen 127.0.0.1:7699]` serves them at
  `http://localhost:7699` for a made-up person in a made-up fleet, with a stand-in control plane inside it and a clock
  pinned to 1 December 2026: signing in, an invite (`/invite?code=demo-invite`), a request waiting for a passkey
  (`/stepup?tenant=home&approval=ap_registry`), a new device (`approval=ap_phone`) and a service the person may not
  use. A browser with the cookie `fleetlayer-signin=demo-session` is signed in; no passkey ceremony can finish there.
  The screenshots on fleetlayer.ai/screenshots are taken from it.
