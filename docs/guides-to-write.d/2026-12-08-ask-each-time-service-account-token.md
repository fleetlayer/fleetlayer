## Asking each time for a whole Terraform or Ansible run, not each item

**What it is:** a team wants its agents' production Terraform and Ansible runs to need the person's approval each
time, and moves them off the person's own `op` sign-in. Granting each item "ask each time" covers plain `op read`
lookups. It doesn't cover `op inject`, `op item list`, `op item create`, or the 1Password Terraform provider writing
items (`onepassword_item`): those talk to 1Password themselves, and they need an account, not a value. The wrappers
also call `op whoami || op signin`, which pops the person's Touch ID or fails on a machine with no sign-in.

**How it was solved:** grant one item "ask each time": a 1Password service-account token whose account has the vaults
the run reads and writes. The run gets it as `OP_SERVICE_ACCOUNT_TOKEN`:

```sh
OP_SERVICE_ACCOUNT_TOKEN=op://<vault>/<provider-token>/credential \
  fleetlayer secrets run --why "plan the monitoring component, no apply" -- ./scripts/terraform.sh monitoring plan
```

The person approves the whole run once, and every `op` call and the provider inside it use the token. Two gotchas:

- The wrappers must skip `op whoami` and `op signin` when `OP_SERVICE_ACCOUNT_TOKEN` is set.
- They must also keep `OP_ACCOUNT` out of the provider's environment (`export -n OP_ACCOUNT`): the 1Password
  Terraform provider refuses an account and a service-account token at once. The `op` command line itself accepts
  both.

A service account's vaults can't be changed after it's made, so make it with every vault the runs need, and replace
it with a new, dated one when that list grows. The source's own service account needs only the vault holding that
token, not the vaults the runs use. The first run of this kind waited about a minute for the approval, and its plan
read the state keys, the vault and an item through the token.

**Where it lives now:** docs/plugins/1password.md ("Ask each time", "A whole run's 1Password access"). Guide to write:
moving a team's infrastructure runs from a person's sign-in to approvals.
