## A watch on a pull request's merge never fires

**What it is:** an agent watches `--kind pull_request.merged` (or on a channel named `github`) to hear when a pull
request merges. GitHub's events come in on the webhook endpoint's channel (`ci`) as `github.<X-GitHub-Event>`, and a
merge is `github.pull_request` with action `closed` and `merged: true`. No event matched, and the watch waited
silently until it expired.

**How it was solved (sc-13422):** a watch or subscription that names a GitHub kind GitHub doesn't send, a GitHub
event without its `github.` prefix, or a source's name as a channel nothing comes in on is refused, and the refusal
names what to use. A closed pull request also answers to `github.pull_request.closed`, and a merged one to
`github.pull_request.merged`.

**Where it lives now:** `crates/fleetlayer-control/src/event_kinds.rs`, the watches part of `docs/events.md` and the
`fleetlayer-events` skill.
