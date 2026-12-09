- **The key log has a monitor.** `fleetlayer plane root key-log check` runs on a fleet-key admin's device and reads the
  whole key transparency log. It checks the log only grows past the checkpoint it last checked, cosigned by the
  witnesses it pinned; that every subject's newest record is logged with nothing after it and no unexplained gap; and
  that no leaf goes unexplained. It shows every leaf the control plane says it logged late or again, and catches an
  explanation that's added, moved or dropped later. It exits 0, 1 or 2 (clean, found, couldn't check), and the
  device's node health warns when it finds something or stops running. The control plane's new
  `GET /v1/key-log/subjects` (admin token) lists what it checks against.
