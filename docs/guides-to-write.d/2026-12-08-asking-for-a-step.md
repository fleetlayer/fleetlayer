## Asking the person to do a step: one click on Done, not a yes or no

- **What it is:** an agent that needs the person to do something only they can (create a token and paste it into
  the secrets manager, sign in somewhere, press a button) asked it as a yes-or-no question, because the skills said
  a question with no options is a yes or no. The person got "Yes / No / your own answer" radio buttons for "Create
  the API key and paste it into …": "Yes" says nothing, and "No" reads as refusing.
- **How it was solved** (sc-10984): a question kind of its own, `done`: one Done button, pressed once the step is
  done, with a box beside it for anything else ("the console is down"; at first behind a "Can't do it yet" button,
  which the person never pressed: the box is always there now, on every question). The first version had a Done
  checkbox and Send, as first asked; the design review asked for one click, and the person chose it. `fleetlayer ask --done "<the steps>"`. The agent's message says `→ Done`, or `→ not done yet; in their own
  words: …`, so words alone never read as done. Apps from before the kind show it
  as a single choice of Done, which still gives an answer the kind takes. The skills now say a step is `--done`.
- **Where it lives now:** `crates/fleetlayer-protocol/src/forms.rs` (`FormKind::Done`), the questions plugin's skill
  and docs/plugins/questions.md; it belongs in the guide on working with agents day to day (asking you things
  without stopping them).
