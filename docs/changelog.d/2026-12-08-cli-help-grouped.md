- **`fleetlayer --help` fits one screen.** The commands come in four groups (Start here, Everyday, Your fleet,
  Admin), one line each; `fleetlayer help --all` lists every command the same way, and
  `fleetlayer <command> --help` still gives a command's whole description. The control plane's commands are now
  `fleetlayer admin …` (`fleetlayer admin acl show`, `fleetlayer admin node add server`), which runs
  `fleetlayer-control` with the rest of the line; `fleetlayer-control` itself works as before, and the docs use
  `fleetlayer admin` throughout.
