- **`fleetlayer session close` no longer refuses a session whose last message says nothing is waiting.** "Nothing is
  waiting on you" and "no need to take a look" used to count as asking the person, because the check matched the
  phrase alone.
- **A send just after a node restarts or relinks waits for the control plane's welcome.** Before the welcome, a send
  that needed to know whether session names are sealed was refused at once. It now waits up to 10 seconds for the
  link to come back, and is refused only if the control plane still can't be asked.
