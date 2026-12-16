## Bringing an agent that has no terminal into the fleet

**What it is:** some agents run their own conversation loop on a machine of their own, such as a hosted personal
assistant with a shell. Nothing on the machine starts them or types into them, so a node can't deliver messages to
them the usual way, and the session tools that answer on the caller's own machine (watches, questions, the notice when
a started session ends) had nowhere to send results.

**How it was solved:** the agent's machine runs a node as its person's machine, and the inbox plugin lists the agent
as a session. Deliveries go into a queue the plugin keeps. The agent runs `fleetlayer inbox --follow` in the background
with `FLEETLAYER_SESSION_ID` set, and reports its status and a note of what it did with `fleetlayer inbox report`. A
send to it is refused once nothing has read the inbox for 10 minutes, so senders aren't told a message arrived when
nobody is listening.

**Where it lives now:** `plugins/inbox`, docs/plugins/inbox.md and the fleetlayer skill. It belongs in the family guide,
for a second person's hosted assistant, once one has run it end to end.
