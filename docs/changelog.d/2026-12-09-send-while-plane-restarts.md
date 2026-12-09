- **A message sent while the control plane restarts no longer fails with "couldn't ask the control plane whether
  session names are sealed".** A node goes by its last welcome, which says whether the plane seals names (the plane
  decides that when it starts), instead of asking again for every send. A plane that comes back sealing still stops
  anything worked out with a name in the clear.
