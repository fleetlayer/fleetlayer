#!/usr/bin/env python3
# A Fleetlayer webhook parser that does what the built-in CircleCI reader does (Apache-2.0, part of Fleetlayer): a
# starting point for a CircleCI endpoint that needs something the reader's settings can't say. Test it:
#   fleetlayer endpoint parser test circleci.py circleci-sample.json --header circleci-event-type=workflow-completed
import json
import sys

FAILURES = {"failed", "error", "unauthorized", "infrastructure_fail", "timedout"}

delivery = json.load(sys.stdin)
d = delivery["body"]
if not isinstance(d, dict):
    sys.exit(0)
kind = delivery["headers"].get("circleci-event-type") or d.get("type", "webhook")
if kind not in ("workflow-completed", "job-completed"):
    sys.exit(0)


def get(*path):
    cur = d
    for p in path:
        if not isinstance(cur, dict):
            return None
        cur = cur.get(p)
    return cur


# <owner/repo> from a GitHub or Bitbucket slug (gh/owner/repo), else the repository URL, else the project's name.
slug = get("project", "slug") or ""
vcs, _, rest = slug.partition("/")
if vcs in ("gh", "github", "bb", "bitbucket") and rest:
    project = rest
else:
    url = get("pipeline", "vcs", "origin_repository_url") or ""
    project = "/".join(url.split("://")[-1].split("/")[1:3]).removesuffix(".git") or get("project", "name")
branch = get("pipeline", "vcs", "branch") or get("pipeline", "trigger_parameters", "git", "branch")
status = get("job", "status") or get("workflow", "status") or "completed"
if status not in FAILURES:
    sys.exit(0)  # successes and cancellations are dropped, as the built-in reader does

what = get("workflow", "name") or "workflow"
if get("job", "name"):
    what += "/" + get("job", "name")
subject = f"{project}@{branch}" if branch else project
summary = f"{what} {status} on {subject}"
sha = get("pipeline", "vcs", "revision")
if sha:
    summary += " " + sha[:7]
if get("pipeline", "vcs", "commit", "subject"):
    summary += ' "' + get("pipeline", "vcs", "commit", "subject").splitlines()[0][:100] + '"'
url = get("workflow", "url")
if url and get("job", "number"):
    url = f"{url.rstrip('/')}/jobs/{get('job', 'number')}"
if url:
    summary += " " + url

print(json.dumps({
    "summary": summary,
    "subject": subject,
    "kind": "circleci." + kind,
    "repeatKey": d.get("id"),
    "body": {"project": project, "branch": branch, "sha": sha, "workflow": get("workflow", "name"),
             "job": get("job", "name"), "status": status, "url": url},
}))
