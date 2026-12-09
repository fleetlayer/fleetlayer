- **A node's shell is the parent only of sessions it starts on its own node.** A session a shell (`-@<node>`) starts
  on another node has no parent, so the `children` rule no longer gives every process of that node's user close and
  read of it. A rule naming the shell grants those where they're wanted.
