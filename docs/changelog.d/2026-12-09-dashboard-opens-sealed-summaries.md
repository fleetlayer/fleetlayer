- **The dashboard opens sealed summaries through its own node** (sc-10505). With `transcript.read` granted to it in
  node.yaml, a signed-in person's sessions show the summaries sealed to the dashboard's machine instead of "Sealed",
  through the node's new `_fleetlayer.dev/summaries/open`, as `fleetlayer fleet` opens them. Summaries the machine
  isn't a reader of still show "Sealed".
