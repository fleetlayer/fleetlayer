- **A scheduler entry's failures clear once its cause is fixed.** Pausing an entry or turning it back on, pointing it
  at another session, removing and adding it again, or a `fleetlayer-scheduler fire` that gets through now starts
  its count of failed fires again. Before, the node stayed unhealthy with the old "not delivered" until the next
  scheduled fire was delivered, which for a daily entry meant a day of alerts (sc-13364).
