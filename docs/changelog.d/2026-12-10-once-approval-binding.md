- **Security fix: an approval for one call goes only to the call that waited for it.** A shared command's run, a tool
  call through a node's gate and an "ask each time" secret now carry a nonce of their own while they wait, and an
  approval `for: once` is spent only by the call it was asked for, with the arguments the person saw. A call that
  stops waiting withdraws its request, and a request whose caller went quiet for two minutes is withdrawn by the
  control plane: approving either says it's no longer waiting and grants nothing, and the next identical call asks
  again. Upgrade nodes together with the control plane: a node from before this can't redeem an approval `for: once`,
  and is told so.
