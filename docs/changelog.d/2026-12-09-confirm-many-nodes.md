- **Confirm every waiting node with one passkey sign-in** (sc-11680). A node whose key isn't confirmed at the sign-in
  service asks by itself every ten minutes, so it stays waiting instead of lapsing after 15 minutes. The sign-in
  service's `/workload/confirm` lists every node waiting. The ones whose key matches the key they use with the control
  plane come ticked, and one button confirms them all. A node's health names that page when its key has waited for
  more than two hours. The sign-in doc now says which nodes to confirm: every node with a sign-in service.
