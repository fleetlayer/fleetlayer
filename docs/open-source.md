# What's open source, and what stays private

Fleetlayer is open source under the Apache License 2.0, all of it: the control plane, the node, sign-in, every plugin,
the dashboard and the phone app's code. There's no paid licence, no "enterprise edition" and no feature held back for
paying customers. Single sign-on, teams, separate organisations, the access policy and the audit log are in the same
repository as everything else, and you can run all of it yourself.

## Hosted Fleetlayer

We're building a hosted version (the [waitlist](https://fleetlayer.ai/#waitlist) is open). It runs the same code you
can run yourself: a hosted control plane is a released `fleetlayer-control`, built from this repository by the public
release workflow, and you can move it to your own machines, or move yours to us, whenever you like.

**Anything a self-hosted fleet could use goes in this repository,** not in the hosted service. That includes the
pieces the hosted service is built from, as they're built: relays, push to the phone apps, file sync, and the tools to
run many control planes on one cluster. A company that wants to run Fleetlayer for its own teams, or for anyone else,
has everything it needs here.

## What stays private, for now

A small part of the hosted service is kept in a private repository. It's the part that only makes sense for us as a
business, and that a self-hosted fleet has no use for:

| Private | Why it isn't useful to you |
|---|---|
| Sign-up, accounts, plans, billing (Stripe) and usage metering | You don't bill anyone for your own fleet |
| The service that rents machines on our own cloud accounts for customers | You rent machines with your own cloud account, with the open [machines plugin](plugins/machines.md) |
| The credentials of Fleetlayer's own GitHub and Slack apps | You create your own apps, as the guides describe |
| Our abuse handling: its tools and the limits it watches | Publishing the limits would tell abusers where they are |
| Our infrastructure's configuration | It describes our servers, not Fleetlayer |

What a hosted customer has to trust doesn't rest on this private code. The control plane that handles your fleet is
the public one, and so is everything that runs on your devices and machines, so you can check what it does.

"For now" means we may publish some of it later, if that ever helps anyone. Anything that turns out to be useful to
self-hosted fleets moves into this repository.
