- **A node links to a control plane behind a private certificate authority.** The `wss://` link and its streams
  trusted only the built-in public roots. They now also trust the machine's own store, or the certificates named by
  `SSL_CERT_FILE` or `SSL_CERT_DIR` when one is set. Add your CA there and restart the node.
