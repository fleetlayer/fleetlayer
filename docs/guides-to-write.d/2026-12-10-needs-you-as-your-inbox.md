## Needs you as your one inbox, on the dashboard, the phone and the terminal

- **What it is:** everything agents need from a person (questions, `--done` steps, approvals, pages to look at,
  sessions stopped on a prompt) now lands in one list, Needs you, on the dashboard, as the phone's second tab and in
  Claude Code's terminal band. Nothing explains using it day to day from start to finish: the filters (kind, and
  Anywhere, Away from desk or At my desk), what folds away while you're out, snoozing, the box on every item that
  writes to the agent (how you redirect an agent from your list), dismissing a question, an answer that resumes an
  ended session, and taking a standing approval back.
- **How it was solved:** sc-11405 (`GET /v1/todo`), sc-11407 and later dashboard PRs, sc-11406 and sc-11626 on the
  phone, sc-10504 (revoking approvals), #108 (questions outlive sessions).
- **Where it lives now:** spread over `docs/plugins/questions.md` (Needs you), `docs/approvals.md`,
  `docs/dashboard.md`, `docs/guides/phone-app.md` and `docs/plugins/claude-code-terminal.md`. It should become one
  guide, "Your inbox: what your agents need from you", linked from day-to-day.md.
