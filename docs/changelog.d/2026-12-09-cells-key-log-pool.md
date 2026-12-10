- **Hosted cells' key logs can be listed with witnesses without counting the cells.** With `key_log_pool` set, the
  provisioner makes key log keys ahead of the cells that use them and serves a `logs/v0` list of them at
  `GET /v1/key-logs` for witnesses to read: padded to a floor, grown in whole blocks, sorted by origin and never
  shrinking. A key is checked unused at every witness before a cell gets it, and one found used burns the pool.
