- **A message to a herdr-core session no longer sends its person's old draft with it.** herdr-core's `terminal.send`
  waits for a draft only until 60 seconds after the last key, then pastes after it and presses Enter. The herdr-core
  plugin now reads screens and presses keys for the node instead. The node holds a message until the input box is
  empty, as it does in herdr, tmux and Rex (sc-13524).
