- **A control plane restart no longer fails the pages and dashboard plugins' health (sc-11863).** After a failed fleet
  read, page chats used to wait for their next regular read, up to five minutes, so a 30-second restart failed the
  plugin's heartbeat for three minutes and alerted. Now a failed read is retried after 5 seconds, backing off to 30
  seconds. Pages and the dashboard report a problem only once reads have failed for 90 seconds, longer than a restart
  takes.
