- **A typo in node.yaml on a self-updating node.** The update's trial fails, and before this fix every newer build
  failed in turn and was held for a day or for good, until someone edited held.json by hand. Now the hold lasts
  until node.yaml changes, and `fleetlayer-node retry-updates` clears holds. Lives in the node-services guide
  (self-update section).
