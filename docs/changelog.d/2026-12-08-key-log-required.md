- **A plane can require a keyed key log.** With `key_log_required: true` in `control.yaml`, the control plane refuses
  to start without `key_log_key_file` instead of warning. Hosted cells set it, and `fleetlayer-cells create` makes each
  cell's key log key next to its audit key.
