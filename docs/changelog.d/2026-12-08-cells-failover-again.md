- **A cell failed over onto a node that's then lost moves again.** The watcher's once-an-hour rule held back every
  cell it had failed over within the hour, so a cell moved onto a node that was lost next stayed there until a person
  moved it. It now holds back only a cell still on the node it left (a failover that failed), and writes that node on
  the Cell (`fleetlayer.dev/auto-failover-from`).
