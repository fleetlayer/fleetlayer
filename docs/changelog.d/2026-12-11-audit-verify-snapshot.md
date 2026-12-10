- **What changed.** `audit verify`, and the scheduled check at `GET /v1/audit/verify`, no longer report a tampered log
  when the log changes while it runs (sc-12334). It read the database piece by piece, so a prune between two reads
  looked like missing rows with signatures that didn't match, and entries written meanwhile looked like hashes past the
  last row. It now reads one snapshot. Two checks outside the database got the same care: a partial tile that a
  publish replaced mid-check with a wider copy holding the same hashes isn't missing, and rows a running prune archived
  after the snapshot are left for the next check, while an archived row past the log's live end is reported. The
  server's problem count also stops counting the lines that only describe a prune.
