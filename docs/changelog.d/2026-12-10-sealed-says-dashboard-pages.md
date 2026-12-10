- **The dashboard and a page's chat seal people's messages** (security, sc-10486, stage 2 of 3). The plugin's own
  node seals each message, with its pictures and files, to the session's node and signs it, so the control plane
  passes it on unread. Turn it on with `say.seal` in the plugin's grants and the plugin in `act_for_people`. The
  session's node takes such a message only from a node anchored at the sign-in service that is the person's own or
  has the same owner, at most 30 a minute for each person. Without the grant, messages go in the clear as before.
  [People's messages](envelopes.md#peoples-messages).
