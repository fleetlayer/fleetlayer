- **A hosted cell's setup code lasts 15 minutes.** The cell provisioner no longer makes a setup code when it makes a
  cell. `POST /v1/cells/<name>/setup-code` answers a code with its `expires_at`, and the cell's control plane refuses
  it after that. `setup_code_hash_file` takes an expiry (unix seconds) after the hash ([Many control planes on one
  cluster](cells.md#requests)).
