## An outside agent's label must never be a name a machine had

**What it is:** an outside agent (an assistant in another company's app, `kiwi@muse`) is named like a session on a
machine. If its label matches a machine your plane has, or had, every rule, subscription and grant written for that
machine (`*@muse`, `finance@muse`) silently starts applying to the outside agent. The reverse holds too: a machine
enrolled later under the label would take the outside agent's rules.

**How it was solved:** one table of claimed names (`name_claims`) shared by machines, removed machines, connected
fleets and outside-agent labels, compared lower-cased after NFKC. Database triggers keep it, so no code path can skip
the check. Adding an agent also refuses a label that stored rows (the policy, subscriptions, watches, shares) already
name as a machine. A related design point for guides on any agent identity: permits that leave a new kind of principal
out of wildcards must never leave it out of deny rules, or `deny: *@*` stops applying to it.

**Where it lives now:** `docs/outside-agents.md`, `crates/fleetlayer-control/src/outside_agents.rs`, migration
`0149_outside_agents.sql`.
