- **Nodes keep the reply window themselves.** With names sealed, whether a message is a reply (which an `only` rule
  lets through) is the receiving node's own record of what its session sent, never the plane's word: a plane can no
  longer get a message past an `only` list by calling it a reply.
