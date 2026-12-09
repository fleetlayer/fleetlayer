- **The dashboard's pages no longer wait on the control plane.** A page shows what the dashboard last read for its
  viewer and reads again in the background, so a slow control plane can't hold it up (Needs you took 5 to 10 seconds
  whenever its last read was more than three seconds old). After an action a page waits at most six seconds for the
  read that shows it, and a control plane restart no longer blanks a page: failing reads keep the last good one for 30
  seconds. Every page answers with a `Server-Timing` header, and a slow one is logged ([Dashboard](../dashboard.md#what-it-reads)).
