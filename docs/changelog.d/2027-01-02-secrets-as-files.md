- **`fleetlayer secrets run` can hand a secret over as a file.** `NAME=file:op://vault/item/field` sets `NAME` to the
  path of a 0600 file holding the value, removed when the run ends. It works for read and ask-each-time items, so a
  value too big for an environment variable (a Terraform state over 128 KiB) can be used. A run that would put one
  in an environment variable is now refused before it starts, with the `file:` form named. Before, exec failed with
  "Argument list too long" (sc-9461).
