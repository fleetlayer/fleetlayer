- **One check for witness lists.** The control plane's witness settings and the hosted provisioner's
  `key_log_witnesses` go through the same check, which now parses each address: an http(s) address with a host, and
  no user name, password, query or fragment. An address with any of those was accepted before.
