- **Every command's `-h` fits an 80-column terminal** (sc-11434). Each subcommand and flag gets one line, its
  description's first sentence, and `--help` still gives the whole of it. A usage line too wide wraps between
  arguments, and `[env: …]` notes moved into the full description. A test walks every command's `-h`, so a new line
  past 80 columns fails CI.
