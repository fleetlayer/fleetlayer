- **The dashboard opens sealed summaries through its own node** (sc-10505). With the two settings that let it read
  sealed conversations (`transcript.read` granted in node.yaml, and the policy naming it in `act_for_people`), a
  signed-in person's sessions show the summaries sealed to the dashboard's machine instead of "Sealed", through the
  node's new `_fleetlayer.dev/summaries/open`, as `fleetlayer fleet` opens them. The node checks `act_for_people` with
  the control plane's new `link/act_for` (a yes kept five minutes, audited once a day per person). Summaries the
  machine isn't a reader of still show "Sealed".
