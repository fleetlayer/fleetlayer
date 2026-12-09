- **A question outlives its session.** A question an agent asked with `fleetlayer ask` used to be withdrawn when its
  session ended or closed, or when its node went 30 minutes without listing the session (and before 7 Dec, at once
  after a deploy). Now it stays open, shown with "This session has ended: answering resumes it." Only the agent
  withdrawing it (`fleetlayer ask cancel`, `--replaces`) or a person dismissing it ends it unanswered. The node keeps
  listing an ended session while it has a question, and lists it again, ended, after a restart (`session/forms` takes
  the session's `tab`).
- **Answering a question whose session ended resumes the session**, by its ID on its node, with the answer as its
  first message. If it can't be resumed, the answer is kept, the person is told why in the answer's reply (`note`),
  and `fleetlayer ask status` shows it. The questions plugin needs the `session.start` grant for this, and a policy
  that doesn't allow by default needs a rule letting `plugin:questions@<node>` start, close and read that node's own
  sessions ([questions](plugins/questions.md#setup)).
- **Dismiss a question.** Dismiss on the dashboard and in the phone app, a key in Claude Code's terminal band, or
  `fleetlayer ask answer <session> <id> --dismiss`, ends a question you won't answer; the agent is told who
  dismissed it. `POST /v1/sessions/form-answer` takes `dismiss: true`.
