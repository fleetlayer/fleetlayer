# Mail

`fleetlayer-mail` emails people when something happens to their sign-in or access: a new approving device, a sign-in
from a device or network not seen for them before, a passkey added or removed, an approving device removed, a sign-out
everywhere. Each email says what happened, when, on what device and from where, and what to do if it wasn't them. The
only link in it is the sign-in service's own address, where acting needs a fresh passkey: no email carries a token, a
code or a one-click button.

It sends through SMTP (Gmail with an app password, any relay, a provider's SMTP endpoint) or Postmark's API. Resend and
Amazon SES are coming; until then, both take SMTP.

[Security emails](../guides/security-email.md) walks through setting it up with Gmail or Postmark.

## Where it runs

On a node of its own Unix user, such as `agents-mail`: it holds the provider's password or token and hears people's
addresses, which agents on other nodes must not read. The control plane holds no mail credentials: it publishes the
events, and the plugin turns them into emails.

## What it hears

The control plane's [`security` channel](../events.md#security-security), whose events carry the person's verified
address (`fleetlayer-control person email`, or the one an upstream sign-in vouched for). Only a plugin a policy rule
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

A password or token lives in a file only the mail node's user may read (the plugin refuses one others can read),
written by the [1Password plugin](1password.md) (`write: [{format: file, path, ref}]`), by OpenBao, or by hand. It's
never in `node.yaml` itself.

| Setting | |
|---|---|
| `from` | The sender, `Name <address>` or `address`. With Gmail, the account's own address. |
| `provider` | `smtp` or `postmark`. |
| `smtp` | `host`, `port` (587), `tls` (`starttls`, or `tls` for 465), `username` and `password_file` together or neither. Never unencrypted. |
| `postmark` | `token_file` (the server token), `stream`. |
| `manage_url` | The sign-in service's address, the page "wasn't you?" sends people to. `https://`. |
| `templates_dir` | Optional: files here replace the built-in words (below). |
| `state_dir` | Optional, `~/.local/state/fleetlayer/mail` by default: the outbox, what it has sent, and the devices it has seen. |

## Which events send an email

| Event | Email |
|---|---|
| `approver.activated` | A new approving device was added, with its signing key's fingerprint. |
| `approver.removed` | An approving device was removed, and by whom. |
| `signin.signed_in` | Only from a device or network (an IPv4 /24, an IPv6 /48) not seen for the person before. The first sign-in heard for a person is remembered without an email, so starting the plugin doesn't mail everyone. |
| `signin.passkey_added`, `signin.passkey_removed` | A passkey was added or removed. |
| `signin.signed_out` | Only a sign-out everywhere. |
| `member.recovered` | Their account was recovered with a recovery invite (a new passkey signs in as them). |
| `member.role_changed`, `member.removed` | Their role in the fleet changed, or they were removed. |
| `member.joined`, `member.admin_added` | To every admin: someone joined with an invite, or became an admin. |
| `access.window_opened` | To every admin: a role's window opened, who asked and who approved. |
| `signin.workload_key_confirmed`, `signin.workload_key_revoked` | They confirmed or revoked a machine's workload key. |

Security emails can't be turned off. At most one email of a kind goes to a person a minute. A person with no verified
address gets none, and the plugin publishes `mail.no_address` on the `notices` channel once for them, so the operator
can set one.

## Sending, retries and health

Each email waits in the outbox until the provider takes it: one file per email, named after the event, 0600 in a 0700
folder, so an event delivered twice queues one email. A failure that may pass (a timeout, a temporary SMTP reply, a
Postmark 429 or 5xx) is tried again after 30 seconds, doubling up to an hour, for a day. A refusal that won't change
(an address refused, a bad request) is given up on at once. Either way, the file is then deleted and `sent.log` keeps
one line: when, the event and kind, and the outcome. No address, subject or body is kept, and none is logged.

An email still waiting after 15 minutes is the plugin's problem on the node's health (`fleetlayer status`, `/healthz`
of the node), with the provider's last answer, so a wrong password or a full quota pages like any other failure.
Postmark is asked not to track opens or links.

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

Bounces and spam complaints through Postmark's webhook (stopping non-security mail to an address that bounced), Resend
and SES adapters, and per-person choices for mail that isn't about security (page shares and mentions).
