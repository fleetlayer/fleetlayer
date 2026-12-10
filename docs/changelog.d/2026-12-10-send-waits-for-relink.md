- **A message sent while a node reconnects waits for it** (sc-11938). Right after the control plane restarted, before
  every node had linked again, `fleetlayer msg send` to a session on one of them answered "node … is offline", and a
  retry a minute later worked. Now a send to a node that answered in the last two minutes waits up to 15 seconds for
  its link and delivers; if it isn't back by then, the answer says it's reconnecting.
