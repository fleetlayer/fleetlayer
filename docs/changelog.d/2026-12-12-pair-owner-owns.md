- **The person who pairs their phone from `fleetlayer up`'s QR code owns their computer** (sc-12516). `up` enrols the
  computer before anyone has joined, and the pairing code then makes its owner, but only signing up through an invite
  handed them the computers nobody owned. So the phone's New Session said "No machine you may start on", and the built-in
  policy refused them any session on their own computer. Found in the stranger run. Making the owner from a pairing code
  (or `fleetlayer phone --token`) now gives them every computer with no owner, as signing up does. A fleet already
  paired this way still needs it once: `fleetlayer admin node owner <computer> <you>`.
