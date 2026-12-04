-- Each pull request's branch, from the pull request events seen, so a comment on it (GitHub's issue_comment, which
-- names the pull request but not its branch) reaches the sessions subscribed to that branch. Kept 30 days.
CREATE TABLE pr_branches (
    tenant TEXT NOT NULL DEFAULT 'default',
    repo TEXT NOT NULL,
    number INTEGER NOT NULL,
    branch TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (tenant, repo, number)
);

-- Repositories whose pushes went unheard: a commit subscription that ended with no run of its commit seen at all.
-- Two different commits in a row with no delivery from the repository in between is a health problem (its webhook
-- may be missing or failing); any run seen for the repository clears it.
CREATE TABLE ci_delivery_gaps (
    tenant TEXT NOT NULL DEFAULT 'default',
    channel TEXT NOT NULL,
    repo TEXT NOT NULL,
    misses INTEGER NOT NULL,
    last_sha TEXT NOT NULL,
    first_miss_at INTEGER NOT NULL,
    last_miss_at INTEGER NOT NULL,
    PRIMARY KEY (tenant, channel, repo)
);
