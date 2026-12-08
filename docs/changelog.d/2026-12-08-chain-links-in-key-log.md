- **Device chain links are in the key transparency log.** Every link the control plane takes is logged as a key leaf
  (its chain, number and hash) in the same transaction, so a link that can't be logged isn't taken.
