# Security emails

People who sign in to your services should hear when something changes on their account: a new device that can
approve as them, a sign-in from somewhere new, a passkey added. This guide sets up the [mail plugin](../plugins/mail.md)
to send those emails, with Gmail or with Postmark.

## 1. Give people addresses

Emails go to each person's verified address. Someone who signs in through Google or your company's provider has one
already, when that provider vouches for it. For anyone else, set it:

```sh
fleetlayer-control person email <person-id> sam@example.com
```

**Check:** `fleetlayer-control person list` shows an address beside each person who should get email.

## 2. A node for mail

The mail plugin holds a password and hears people's addresses, so it runs on a node of its own Unix user, not beside
your agents. Add a Unix user for it (`sudo useradd --create-home agents-mail`) and set a node up under that user as
in [A second Unix user on the same machine](node-services.md#a-second-unix-user-on-the-same-machine), with its own
node token (`fleetlayer-control node add agents-mail`). Its token and key stay readable only by that user. Run it
against a control plane you run yourself: a node that marks its plane `untrusted` gives the mail plugin no events
from it until events are signed, so no email goes out ([Mail](../plugins/mail.md)).

**Check:** `fleetlayer fleet` lists `agents-mail` as online.

## 3. The sending account

**Gmail.** Use an app password, never the account's own password. In your Google Account, open Security, then
2-Step Verification (it has to be on), then App passwords at the bottom. Name it "Fleetlayer", create it, and copy the
16 letters. Save them where only the mail node's user can read them:

```sh
sudo -iu agents-mail sh -c 'umask 077; mkdir -p ~/.config/fleetlayer; cat > ~/.config/fleetlayer/mail-password'
# paste the 16 letters, Enter, then Ctrl-D
```

Gmail sends as the account's own address, so `from` is that address. Gmail allows a few hundred emails a day from an
account, which is plenty for security email.

**Postmark.** Create a server, add your sending domain under Sender Signatures, and add the DKIM and Return-Path records
it shows to your DNS. Then copy the server's API token into `~/.config/fleetlayer/postmark-token` the same way.

With 1Password, the [1Password plugin](../plugins/1password.md) writes the file for you from an item, so the secret
lives only in your vault.

**Check:** the file is mode 600 and owned by `agents-mail` (`ls -l`).

## 4. Configure and allow it

Add the plugin to the mail node's `node.yaml` (the full settings are on the [plugin page](../plugins/mail.md)):

```yaml
plugins:
  - name: mail
    command: fleetlayer-mail
    grants: [event.subscribe, event.subscribe.security, event.publish]
    config:
      from: "Fleetlayer <you@gmail.com>"
      provider: smtp
      smtp: { host: smtp.gmail.com, port: 587, username: you@gmail.com, password_file: ~/.config/fleetlayer/mail-password }
      manage_url: https://signin.example.com/
```

And let it hear the `security` channel, in the access policy:

```yaml
allow:
  - { who: plugin:mail@agents-mail, can: subscribe, to: channel:security }
```

Nothing else may subscribe to `security`: its events carry people's addresses and where they signed in from.

**Check:** `fleetlayer-control acl test` with a case `{from: plugin:mail@agents-mail, can: subscribe, to:
channel:security, expect: allow}` passes, and the same case for an agent expects `deny`.

## 5. Send a test

```sh
sudo -iu agents-mail fleetlayer-mail send-test --config mail.yaml --to you@example.com
```

`mail.yaml` holds the plugin's `config:` section on its own. Then restart the node so it starts the plugin.

**Check:** the test email arrives, and `fleetlayer status` on the mail node shows the plugin with no problem. Add a
passkey on the sign-in service: an email about it arrives within a minute.

## When it goes wrong

- **An email waits and the node's health says so:** the problem names the provider's answer. A refused password means
  the app password was revoked or mistyped; a Postmark 401 means the token is wrong.
- **Nobody gets email:** check the policy rule names the plugin exactly (`plugin:mail@<node>`; a pattern doesn't count)
  and the node has the `event.subscribe.security` grant. The node's log says "can't hear the security channel" when
  either is missing.
- **One person gets none:** they have no verified address. The plugin publishes `mail.no_address` on `notices` once
  for them.
