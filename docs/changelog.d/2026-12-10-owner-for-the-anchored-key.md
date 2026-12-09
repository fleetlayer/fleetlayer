- **Another machine's owner counts only for the key its sealing keys were anchored to** (security, sc-10404). With
  same-owner sealing on, a node asked the sign-in service who owns another machine by name and took the answer
  whatever key it was about. If the name was reused for a new machine of someone else's, the old machine's anchored
  keys got the new owner, and summaries and session names could be sealed to keys its previous owner still held. The
  node now checks that the answer is for the workload key it anchored that machine's keys to, and leaves the machine
  out when it isn't, as for an owner it can't check.
