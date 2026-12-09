- **The dashboard's event lists no longer hold up the control plane.** Reading a fleet's newest events (the Overview and
  Events pages on every refresh) sorted all of its events to find them: on a production copy with 377,000 events,
  0.3 s for one read and 0.8 s for a burst of 35, each holding one of the database's eight connections, so other
  requests waited seconds for one. A new index (migration 0139) reads them newest first: under 1 ms for one read and
  30 ms for the burst. The plain list also stops reading each event's body, which it never shows (sc-10629).
