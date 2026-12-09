- **Every item on Needs you has a box to write to its agent.** A step to do (`fleetlayer ask --done`), a yes or no
  and a choice used to take your own words only when the agent allowed them, and a request for approval had none.
  Now every question takes them (no agent can turn it off: `--no-other` and the form's `other` are gone), a
  prompt's "tell it what to do instead" box is open from the start, and a request or a prompt with no box of its own
  gets one that sends a message to the session behind it. It's how you redirect an agent from your list. "Can't do it
  yet" is gone from the dashboard and the terminal's question band: write in the box instead. The rule is in
  DESIGN.md, so it can't come back.
- **Needs you keeps your place.** Coming back to the tab or window, or any live update, used to open the first item
  again, because the page refreshed without the one you had open. Now the address's `?item=` is kept by every
  refresh, with the scroll position and anything typed, and when the open item is answered elsewhere (or by you) the
  next one below it opens, never the first. A browser check in CI fails if it ever jumps again.
- **Answering on Needs you moves straight to the next item.** An answer, Done, Approve, Deny or words sent to the
  agent show a spinner on the button until it's taken, then open the next one, below it in the list, else above, with its box ready to type in. It never sits on
  the answered item or goes back to the first, and Cmd+Enter works the same as the button. With nothing left the list
  says "All caught up". A refused answer stays on its item with why and your words. Send is now a round arrow inside
  the box, shown once there's something to send.
- **The Send spinner is calm.** It spun frantically because every live update took the card out of the page and put
  it back, starting the spinner over, and an answer sets off several updates at once. Now the page waits for the
  answer before it updates, and the spinner is a small, slow quarter arc.
