- **A watch or subscription on a kind nothing sends is refused, with the kind to use.** `--kind pull_request.merged`
  gets "use --kind github.pull_request.merged", and a `github` channel that nothing comes in on names the channel
  GitHub's events do arrive on. Before, such a watch waited silently until it expired.
- **`github.pull_request.merged` and `github.pull_request.closed`.** A closed pull request's event answers to
  `github.pull_request.closed` too, and a merged one's to `github.pull_request.merged`, so "tell me when this merges"
  is one watch: `fleetlayer watch ci --subject org/repo#946 --kind github.pull_request.merged`.
