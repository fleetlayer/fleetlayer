## A secret too big for an environment variable

**What it is:** a Terraform state kept in 1Password (over 128 KiB) can't be handed to a command in an environment
variable. Linux caps one variable at 128 KiB (MAX_ARG_STRLEN), and exec fails with "Argument list too long", which
doesn't say which variable was too long or why.

**How it was solved:** `fleetlayer secrets run` takes `NAME=file:op://…`. `NAME` is set to the path of a 0600 file
holding the value, in a folder only the user can read, removed when the run ends. It works for ask-each-time items as
well as read ones. A value over the limit in a plain variable is refused before the run, and the refusal names the
`file:` form. Compressing the item was the workaround before.

**Where it lives now:** docs/plugins/1password.md (Using the items), the fleetlayer-1password skill.
