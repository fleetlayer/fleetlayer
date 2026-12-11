- **An Orca chat stays in the fleet when the node restarts while Orca is open.** If Claude Code's sessions were read
  before herdr's, the node could take the chat for a herdr tab's session in the same folder, and the chat vanished
  into that tab. The node now waits until every plugin has listed its sessions before matching sessions to panes.
