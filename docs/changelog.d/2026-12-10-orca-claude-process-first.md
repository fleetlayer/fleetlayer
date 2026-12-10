- **An Orca terminal's Claude Code session is the one Claude Code itself runs.** When Claude Code's session registry
  still holds an entry whose process number a shell or tool in the same terminal has since taken, the Orca plugin
  now picks Claude Code's own entry, so the terminal keeps its real session ID.
