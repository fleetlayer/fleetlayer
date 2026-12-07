## A Kubernetes label can't hold a timestamp

- **What it is:** a label value is at most 63 characters of letters, digits, `-`, `_` and `.`, so an RFC 3339 time
  (`2026-12-08T09:00:00Z`, with its colons) is refused. Annotations take any text, but an admission policy or a
  selector can match only labels.
- **How it was solved:** the cell manager labels a deleted cell's namespace with the deletion request's time as Unix
  seconds (`fleetlayer.dev/deleting=1796720400`), and the full time stays in the Cell's spec and annotations. The
  purger's policy deletes only a `cell-*` namespace carrying that label, so it can't reach a live cell's namespace.
- **Where it lives now:** `crates/fleetlayer-cells/src/purge.rs` (`deleting_label`) and the manager's reconcile, with
  "Deleting a cell" in `docs/cells.md`. Belongs in a guide on safe deletion in a Kubernetes operator.
