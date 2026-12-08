- **`fleetlayer plane root init` checks a plane it just set up with your account,** not with a question you could only
  answer yes to. After the set-up, it asks the account service that gave the setup code which plane the code belongs
  to (by the code's hash) and waits up to 3 minutes for it; another ID stops it before the root is made or pinned. It
  runs in a script or an agent with no terminal. `--plane` is the fallback, `--account-url` names a staging account
  service, and `--self-hosted` skips the check for a self-hosted plane with no account service.
  Neither is taken for a plane under fleetlayer.cloud, and `--self-hosted` isn't taken for a hosted setup code (hosted
  cells' codes now start `frs_h_`); another account service prints a warning.
