- **Fixed:** a long message could stop in a Claude Code session's input line, unsent, and none of the phone's
  buttons would move it (sc-13270). Claude Code shows the start of a long line as a `[Pasted text #N]` pill with the
  rest typed out after it, and Fleetlayer didn't recognise that as its own message, so it never pressed Enter. Now it
  does. Send anyway only presses Enter, whatever part of the message went in. Delete takes the message off your phone
  every time, and empties the input line when it holds only that message. Clear works again: Claude Code's clear key
  stopped emptying the line, so Fleetlayer now presses `ctrl+u` until the line is empty, which never stops the agent.
