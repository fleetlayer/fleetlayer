- **A node's Restart sessions can be stopped while it runs** (sc-10491). Whoever started it gets **Stop** beside the
  progress on the dashboard's Machines page, and "Stop restarting" on the node's heading on the phone. The session
  being restarted finishes coming back, no other starts, and the progress then says "Stopped after 2 of 5". Before, a
  roll couldn't be stopped, and another one on that node was refused until it ended, up to 16 minutes per busy
  session. An admin can stop anyone's with `DELETE /v1/nodes/restart?node=<node>`.
