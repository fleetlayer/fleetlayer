- **The dashboard's first run.** With no computer yet, Overview, Sessions and Machines show the one line that installs
  Fleetlayer on a computer, with a Copy button. With one computer and no sessions, Overview says what to do next and shows
  the computer with its name, its OS and **Start a session**, leaving out the numbers and lists that would all read zero. With nothing waiting, Approvals
  and Questions say so in one quiet line instead of an empty card, and empty lists lose their icons.
  `fleetlayer-dashboard demo --fleet one|none` shows both states, and the screenshot suite takes them.
- **A short install address.** `curl -fsSL https://fleetlayer.ai/install | sh` installs Fleetlayer: the address redirects
  to `install.sh` on GitHub, and the docs and the dashboard use it.
