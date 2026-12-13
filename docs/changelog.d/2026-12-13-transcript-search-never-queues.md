- **A slow transcript search no longer holds up the others** (sc-12752). A node ran one search at a time. After a
  restart, while its index caught up, every search scanned for up to 25 seconds, so searches queued and timed out
  together. A Mac's node stopped answering them for five minutes that way. A node now runs four at once, and a fifth
  waits at most five seconds before it's refused as busy. A scan answers with what it found within 15 seconds. The
  index answers through its own read-only connection, so a long indexing round no longer blocks a search. Each search
  is logged with how long it took and how it was answered, never with its text.
  [Transcript search](protocol.md#transcript-search)
