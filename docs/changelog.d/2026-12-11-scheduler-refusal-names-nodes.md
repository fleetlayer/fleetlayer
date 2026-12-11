- **`fleetlayer-scheduler add`'s refusal names where a scheduler runs** (sc-12397). When it refuses an entry because no
  scheduler plugin runs for that user on this node, it now names the nodes whose scheduler plugin is running, from
  their status readings, and says an entry added there still messages sessions on any node
  ([scheduler](plugins/scheduler.md#entries-agents-add-schedulerd)).
