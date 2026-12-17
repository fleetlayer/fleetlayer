## A Codex session looks stuck, but it's asking a question while it works

**What it is:** Codex 0.178's agent can ask its person a multiple-choice question without stopping. It calls a
`request_user_input_async` tool, which answers `{"accepted":true}` at once, and the TUI shows "Queued follow-up
inputs, ? 1 question, ⇧← to answer" while the agent keeps working. No app-server request is sent. The question arrives
only as a completed `agentMessage` item with `delivery: "async"` and a `questions` list (titles and plain-string
options). A client that only handles server requests (`item/tool/requestUserInput` and the approvals) never sees it.
The thread is flagged `waitingOnUserInput`, so the session reads as blocked, but nothing shows to answer.

**How it was solved:** the codex plugin shows such an item as a question prompt, with its options and room to type.
No method answers the question directly. The answer is the person's next message (`turn/steer` while the agent works,
`turn/start` otherwise). The prompt clears when the person answers, types in the TUI or sends their own message, but
not when another session's message arrives.

**Where it lives now:** `plugins/harness/src/codex.rs` (`asked_of`, `async_answer`, `Thread::prompt`), and
docs/plugins/codex.md (Answering its prompts). Belongs in a guide on Codex sessions and the prompts each harness can
raise.
