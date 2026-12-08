- **Builds take turns where they collide.** A machine short of room with two or more sessions working on it, and no
  lease for it, offers **Let them take turns** on its card in the dashboard's Machines page. One tap adds a one-slot
  lease kind named after the machine and tells the sessions working there to run their builds with `fleetlayer lease
  run <machine>`; **Stop** on the same card takes it away. The leases plugin keeps these in its state file, never your
  settings, and takes `turns` from people and agents ([leases](plugins/leases.md#builds-that-take-turns)).
