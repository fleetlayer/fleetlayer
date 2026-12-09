## A question to the person must outlive the agent that asked it

- **What it is:** an agent asks its person something without stopping (`fleetlayer ask`) and goes on working,
  finishes, and is closed, or its machine deploys a new build. If the question goes with the session, the person's
  decision simply vanishes from their phone and dashboard, and nobody notices. A node that has just restarted also
  hasn't listed its sessions yet, so "the node doesn't know this session" can't be read as "the session ended".
- **How it was solved** (8 Dec 2026): nothing ends a question but its asker withdrawing it or a person dismissing it.
  The node keeps listing an ended session while it has a question, and lists it again, ended, after a restart once
  its session managers have listed theirs. Answering resumes the session by its ID with the answer as its first
  message; one that can't be resumed keeps the answer and says why. A send cut short by a restart is never followed by
  a resume (the model of questions found that double send).
- **Where it lives now:** docs/plugins/questions.md, the `fleetlayer-questions` and `fleetlayer-practices` skills, the
  `questions` model in fleetlayer-models; it belongs in the guide on asking the person without stopping, and the one
  on closing sessions.
