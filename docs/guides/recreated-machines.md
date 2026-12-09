# Machines you delete and recreate

A rented build box that's deleted when idle and recreated from cloud-init, a CI runner, a VM you rebuild from an image:
each needs a node, and a node needs a token. A long-lived token must never go in cloud-init's `user_data`, an image or a
config file, because providers keep those. Give the machine a **join token** instead: it works once, for an hour unless
you say otherwise, and the machine trades it for its own token the first time it reaches the control plane.

## What goes where

| On the machine, from cloud-init or the image | Placed by you (or your automation) at each recreation |
| --- | --- |
| Fleetlayer's binaries | a join token in the node's token file, over SSH |
| `~/.config/fleetlayer/node.yaml` (no secrets in it) | |
| `loginctl enable-linger` for the node's Unix user | |

## Set it up once

On the control plane's machine, add the node and print a join token instead of its token:

```sh
fleetlayer admin node add build-1 --owner team:infra --join-token --for 1h
```

Cloud-init (or the image) installs Fleetlayer and writes `node.yaml`, which names the control plane and the token file
but holds no token:

```yaml
name: build-1
control:
  url: wss://control.example.com/v1/link
  token_file: ~/.config/fleetlayer/node-token
```

## Each time the machine is created

1. Make a join token on the control plane's machine (one minute to 24 hours; a newer one replaces one that wasn't used):

   ```sh
   fleetlayer admin node join-token build-1 --for 30m
   ```

2. Put it in the machine's token file over SSH, without it touching a disk anywhere else:

   ```sh
   fleetlayer admin node join-token build-1 --for 30m |
     ssh build-1 'umask 077; mkdir -p ~/.config/fleetlayer; cat > ~/.config/fleetlayer/node-token'
   ```

3. Start the node: `loginctl enable-linger` once for its user, then `fleetlayer-node install`.

At its first contact the node sends the join token and its public key to the control plane (`POST /v1/nodes/join`).
It gets its own token back, which it writes over the join token (mode 0600, renamed into place), and its key is
pinned in the same call. The token the node had before stops working at that moment, so whatever was left of an
earlier machine is cut off.

A join token works once. A second try with it, an expired one, an unknown one, or one for a node that has been removed
since all get the same refusal, and attempts from one address are limited to ten a minute. The node shows the refusal
in `fleetlayer status`, never the token. Each join is published on the `access` channel (`node.joined`: the node, who
made the join token, and the address it came from) and written to the audit log, so an unexpected one is seen.

## Rotating a node's token

If a node's token may have leaked, or you rotate them on a schedule:

```sh
fleetlayer admin node rotate-token build-1
```

- **A linked node** is sent its new token over its link. It writes the token over the old one and confirms, and only
  then does the old one stop working. Nobody sees the token. The command waits up to a minute and says how it ended.
- **A node that isn't linked** gets its new token when it next links. Its old token keeps working meanwhile.
- **A node that never confirms** keeps working with whichever token it links with next. The rotation times out after
  five minutes, and `fleetlayer admin node list` says so under the node.
- **`--print`** replaces the token at once and prints the new one, for a node you'll update by hand. A node still
  holding the old token is cut off at that moment.

Every rotation is published on `access` (`node.token_rotated`) and audited.

## OpenBao and other workload identity

The sign-in service trusts a node's workload key ([OpenBao](openbao.md)) for one *enrolment* of the node. Which
events start a new enrolment:

| Event | OpenBao confirmation |
| --- | --- |
| `node add` (a new node, or the same name added again) | reset: an admin confirms the node's key again |
| A join with a join token (a recreated machine) | reset: an admin confirms the new machine's key |
| `node rotate-token`, with or without `--print` | kept |
| `fleetlayer move` | kept |

After a reset the node gets no OpenBao token until an admin confirms its key again. The node asks by itself: open
the sign-in service's `/workload/confirm`, sign in with your passkey, and confirm it with any others waiting (it's
ticked when its key matches the one it uses with the control plane; otherwise check the fingerprint against
`fleetlayer identity status` on it). A machine you recreate often should read secrets that don't need OpenBao, or get the
confirmation as part of bringing it up.

## Things to know

- Only the operator makes join tokens (`fleetlayer admin` on the control plane's machine). Nothing that reads the
  fleet over the API can make one.
- The join goes to the same address as the link: `https://` when the link is `wss://`. A link over `ws://` joins over
  `http://`, and both send a token in the clear, so the node allows them only when the host resolves to loopback or
  private addresses alone (RFC 1918, RFC 4193, link-local, and the 100.64.0.0/10 range Tailscale uses), connects to the
  address it checked, and refuses anywhere else, saying why.
- A join token can be bound to the node key the machine will have (a provisioner's always are), and then only a node
  that proves it holds that key can trade it. Don't put the key and the token in the same place (one cloud-init user
  data, one file you copy over): whoever reads one would read both.
- Join tokens start `flj_` and node tokens `fln_`. Neither appears in logs, errors or events.
