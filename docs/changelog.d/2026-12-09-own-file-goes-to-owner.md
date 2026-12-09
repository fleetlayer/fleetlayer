- **A change to your own instruction file comes to you** (sc-11684). An agent's proposal for a person's own file
  (`own:<name>@<node>`) went to the fleet's admins, though the machine holding the file writes it only with that
  person's own device's signature, so a member's could be approved by nobody. Now it goes to the file's owner, admin or
  not, and a proposal for a file whose owner isn't in the fleet is refused.
