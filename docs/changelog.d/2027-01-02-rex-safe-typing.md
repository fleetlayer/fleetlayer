- **Messages to Rex sessions are typed in only when the input box is empty.** The Rex plugin now reads a terminal's
  screen and presses keys for the node, which types a message the way it does for herdr: only into an input box it
  can read, only when the box is empty, and Return only once the box shows exactly the message. Before, the plugin
  pasted a message in blind. A message could land in what the person was writing and send it with the Return
  (sc-12951).
