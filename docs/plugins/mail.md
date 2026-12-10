# Mail

`fleetlayer-mail` emails people when something happens to their sign-in or access: a new approving device, a sign-in
from a device or network not seen for them before, a passkey added or removed, an approving device removed, a sign-out
everywhere. Each email says what happened, when, on what device and from where, and what to do if it wasn't them. The
only link in it is the sign-in service's own address, where acting needs a fresh passkey: no email carries a token, a
code or a one-click button.

With `tell_people: true` it also emails people when a page or session is shared with them or they're mentioned on a
page, following each person's own choice of Slack, email or both ([below](#shares-and-mentions)).

It sends through SMTP (Gmail with an app password, any relay, a provider's SMTP endpoint), or the APIs of Postmark,
Resend or Amazon SES.

[Security emails](../guides/security-email.md) walks through setting it up with Gmail or Postmark.

## Where it runs

On a node of its own Unix user, such as `agents-mail`: it holds the provider's password or token and hears people's
addresses, which agents on other nodes must not read. The control plane holds no mail credentials: it publishes the
events, and the plugin turns them into emails. On a node whose control plane it doesn't trust (`control.untrusted`),
it gets no events from that control plane until events are signed, since forged ones would send mail from your sender.

## What it hears

The control plane's [`security` channel](../events.md#security-security), whose events carry the person's verified
address (`fleetlayer admin person email`, or the one an upstream sign-in vouched for). Only a plugin a policy rule
names exactly may subscribe:

```yaml
# node.yaml on the mail node
plugins:
  - name: mail
    command: fleetlayer-mail
    grants: [event.subscribe, event.subscribe.security, event.publish]
    config:
      from: "Fleetlayer <you@gmail.com>"
      provider: smtp
      smtp:
        host: smtp.gmail.com
        port: 587              # STARTTLS; tls: tls for port 465
        username: you@gmail.com
        password_file: ~/.config/fleetlayer/mail-password
      manage_url: https://signin.example.com/
```

```yaml
# the access policy
allow:
  - { who: plugin:mail@agents-mail, can: subscribe, to: channel:security }
```

With Postmark instead:

```yaml
      provider: postmark
      postmark:
        token_file: ~/.config/fleetlayer/postmark-token
        stream: outbound       # the message stream, outbound by default
```

With Resend, or with Amazon SES (an IAM user's key allowed only `ses:SendEmail`; requests are signed with AWS's
Signature Version 4):

```yaml
      provider: resend
      resend: { api_key_file: ~/.config/fleetlayer/resend-key }
```

```yaml
      provider: ses
      ses:
        region: eu-west-1
        access_key_id: AKIA…
        secret_access_key_file: ~/.config/fleetlayer/ses-secret
        configuration_set: fleetlayer   # optional
```

A password or token lives in a file only the mail node's user may read (the plugin refuses one others can read),
written by the [1Password plugin](1password.md) (`write: [{format: file, path, ref}]`), by OpenBao, or by hand. It's
never in `node.yaml` itself.

| Setting | |
|---|---|
| `from` | The sender, `Name <address>` or `address`. With Gmail, the account's own address. |
| `provider` | `smtp`, `postmark`, `resend` or `ses`. |
| `smtp` | `host`, `port` (587), `tls` (`starttls`, or `tls` for 465), `username` and `password_file` together or neither. Never unencrypted. |
| `postmark` | `token_file` (the server token), `stream`. |
| `resend` | `api_key_file`. A retry sends the event's key as Resend's `Idempotency-Key`, so it never sends twice. |
| `ses` | `region`, `access_key_id`, `secret_access_key_file`, `configuration_set` (optional). |
| `manage_url` | The sign-in service's address, the page "wasn't you?" sends people to. `https://`. |
| `templates_dir` | Optional: files here replace the built-in words (below). |
| `bounces_channel` | Optional: the channel a Postmark webhook endpoint (reader `postmark`) publishes bounces on. |
| `state_dir` | Optional, `~/.local/state/fleetlayer/mail` by default: the outbox, what it has sent, and the devices it has seen. |
| `tell_people` | Optional, `false` by default: email people of shares and mentions too ([below](#shares-and-mentions)). |
| `settings_url` | Optional: where people choose how they're told, such as the dashboard's Access tab (`https://dashboard.example.com/access`). The last line of those emails. `https://`. |

## Which events send an email

| Event | Email |
|---|---|
| `approver.activated` | A new approving device was added, with its signing key's fingerprint. |
| `approver.removed` | An approving device was removed, and by whom. |
| `signin.signed_in` | Only from a device or network (an IPv4 /24, an IPv6 /48) not seen for the person before. The first sign-in heard for a person is remembered without an email, so starting the plugin doesn't mail everyone. |
| `signin.passkey_added`, `signin.passkey_removed`, `signin.passkey_renamed` | A passkey was added, removed or renamed. |
| `signin.upstream_linked`, `signin.upstream_unlinked` | An account at another provider (Google) was linked or unlinked. |
| `signin.signed_out` | Only a sign-out everywhere. |
| `member.recovered` | Their account was recovered with a recovery invite (a new passkey signs in as them). |
| `member.role_changed`, `member.removed` | Their role in the fleet changed, or they were removed. |
| `member.joined`, `member.admin_added` | To every admin: someone joined with an invite, or became an admin. |
| `access.window_opened` | To every admin: a role's window opened, who asked and who approved. |
| `signin.workload_key_confirmed`, `signin.workload_key_revoked` | They confirmed or revoked a machine's workload key. |

Security emails can't be turned off. At most one email of a kind goes to a person a minute. A person with no verified
address gets none, and the plugin publishes `mail.no_address` on the `notices` channel once for them, so the operator
can set one.

## Shares and mentions

With `tell_people: true`, the plugin also hears the control plane's [`people` channel](../events.md#people-mentions-and-shares)
and emails a person when someone shares a page or a session with them (`person.shared`) or mentions them on a page
(`person.mentioned`). It needs the grant `event.subscribe.people` and two more rules in the access policy: one naming it
for `channel:people` (only a plugin a rule names exactly hears it), and one for `channel:notices`, where it hears the
Slack plugin say whom it told:

```yaml
# node.yaml on the mail node
    grants: [event.subscribe, event.subscribe.security, event.subscribe.people, event.publish]
    config:
      # … as above
      tell_people: true
      settings_url: https://dashboard.example.com/access
```

```yaml
# the access policy
allow:
  - { who: plugin:mail@agents-mail, can: subscribe, to: [channel:security, channel:people, channel:notices] }
```

Without the `channel:notices` rule the plugin never hears whom Slack told, so people who never chose get an email as
well as a Slack message. It says so in its log at start and as its problem on the node's health (`fleetlayer status`,
`/healthz`): "unchosen people will get email as well as Slack: add the notices rule (allow: {who:
plugin:mail@<node>, can: subscribe, to: channel:notices})". A refused `channel:people` is a problem too.

What's shared may be private, so these emails carry nothing from the page or session: no title, no quoted text, no
folder or tab name. Plain text only:

```text
Subject: Sam shared a page with you

Sam shared a page with you.

https://pages.example.com/sam/2026-12-03-plan/

To choose how Fleetlayer tells you of shares and mentions: https://dashboard.example.com/access
```

A session share says "Sam shared a session with you", with a link only if the event carries one; a mention says "Sam
mentioned you on a page". Only an `https://` link goes in an email; any other is left out. Without `settings_url`, the
last line points to Notifications on the dashboard's Access tab (under People).

**As each person chose.** Each event carries the person's routes for its kind (`routes`, kept by the control plane, see
[Notifications](../dashboard.md#notifications)):

| `routes` | Email |
|---|---|
| lists `email` | Sent. |
| `["default"]` (they never chose), or no `routes` | Held for a minute, and sent only if the Slack plugin didn't tell them (no `people.delivered` with route `slack` and result `sent` for the same event). With no Slack plugin, or no Slack user for them, the email goes after the minute. |
| anything else | None. |

**One a minute.** At most one of these emails per person and kind (shares, mentions) a minute. More within the minute
wait for the next email, which counts them ("Sam shared a page with you, and 2 more shares"): none is dropped. An
address that bounced for good gets none of these (security emails still go).

**Only people, with an address.** An event without a person (`toId`) is ignored. A person with no verified address gets
no email, and the plugin publishes `mail.no_address` once for them. How each one went is published on `notices` as
`people.delivered` (`{to, kind, route: "email", result, eventId}`, `result` one of `sent`, `failed`, `no_address`), as
the Slack plugin does for its own. `fleetlayer-mail preview person.shared` prints one with made-up details.

## Sending, retries and health

Each email waits in the outbox until the provider takes it: one file per email, named after the event, 0600 in a 0700
folder, so an event delivered twice queues one email. A failure that may pass (a timeout, a temporary SMTP reply, a
Postmark 429 or 5xx) is tried again after 30 seconds, doubling up to an hour, for a day. A refusal that won't change
(an address refused, a bad request) is given up on at once. Either way, the file is then deleted and `sent.log` keeps
one line: when, the event and kind, and the outcome. No address, subject or body is kept, and none is logged.

An email still waiting after 15 minutes is the plugin's problem on the node's health (`fleetlayer status`, `/healthz`
of the node), with the provider's last answer, so a wrong password or a full quota pages like any other failure.
Postmark is asked not to track opens or links.

## Emails the fleet asks for

The control plane can also ask the plugin for an email it has already allowed, such as a page sent to the person who
asked for it (`_fleetlayer.dev/mail/send`, from the node; the plugin takes the `mailer` role for it). The control
plane decides who may send what to whom; the plugin checks only what a provider would refuse or a person shouldn't
get: the address, a one-line subject, images of JPEG, PNG or GIF only (at most 60, and 7 MB in all, under Postmark's
10 MB a message once encoded), no address that bounced for good, and no more than 50 such emails a day to one person,
however many agents ask. Each waits in the outbox like any other, once per key.

The control plane asks only a plugin an admin names in the access policy, since it receives the email's content and
the person's address: `mailers: ["plugin:mail@<node>"]`, one plugin on one node each, never a pattern, tried in
order. A plugin's own claim to the `mailer` role isn't enough ([access control](../access-control.md#mail-plugins)).

Images go inside the email, shown by content ID: a `multipart/related` message over SMTP and SES, inline attachments
with Postmark and Resend.

## Bounces and complaints

With Postmark, the plugin hears when an address bounces for good or marks an email as spam, and keeps that address's
SHA-256 in `suppressed.json`. Security emails still go there, since they can't be turned off, but nothing else will.
The plugin publishes `mail.bounced` on `notices` once per address, so the operator can check the person's address.
Set it up:

```sh
umask 077; head -c 24 /dev/urandom | base64 > postmark-hook-password
fleetlayer admin endpoint add --label postmark --channel mail-bounces --reader postmark --secret-file postmark-hook-password
```

In Postmark's server, under Webhooks, add one for Bounce and Spam Complaint at the URL it printed, with basic auth
(any user name, the password from the file). Then name the channel in the plugin's config: `bounces_channel:
mail-bounces`. Events on that channel carry an address's hash and domain, never the address. An SMTP provider has no
webhook; its permanent refusals (5xx) are given up on at once and show in `sent.log`.

## The words

Each kind has a subject and a body, plain text in [minijinja](https://docs.rs/minijinja) templates. The HTML part is
the text, escaped, in paragraphs, with only `manage_url` made a link. To change the words, put files in
`templates_dir/<kind>/subject.txt` or `body.txt`; a file left out keeps the built-in one. The variables are the event's
body (`name`, `handle`, `device`, `ip`, `client`, `node`, `by`, `signFingerprint`…), `when` and `manage_url`.

```sh
fleetlayer-mail preview approver.activated                    # the built-in words, with made-up details
fleetlayer-mail preview approver.activated --templates ~/.config/fleetlayer/mail-templates
fleetlayer-mail send-test --config mail.yaml --to you@example.com   # one email through the provider
```

`send-test` takes the plugin's `config:` section as a YAML file of its own.

## Coming

Bounces through Resend's and SES's own notifications.
