- **A session waiting at Claude Code's first-run setup shows as needing you** (sc-12890). Claude Code registers no
  session while it shows its theme picker, sign-in or folder trust question, so under tmux the session read as idle,
  and the phone showed it with no state. It's now listed as blocked, so it shows under what needs you. A start refused
  at one of those screens also says which kind in `data.screen` (`first-run`, `login` or `trust`), under tmux and herdr
  alike, so an app can put it in its own words.
