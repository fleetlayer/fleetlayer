## Asking the person to do a step: a Done box, not a yes or no

- **What it is:** an agent that needs the person to do something only they can (create a token and paste it into
  the secrets manager, sign in somewhere, press a button) asked it as a yes-or-no question, because the skills said
  a question with no options is a yes or no. The person got "Yes / No / your own answer" radio buttons for "Create
  the API key and paste it into …": "Yes" says nothing, and "No" reads as refusing.
- **How it was solved** (sc-10984): a question kind of its own, `done`: one Done checkbox, ticked once the step is
  done, with the usual box for the person's own words beside it ("done, and it's in the vault", or "the console is
  down"). `fleetlayer ask --done "<the steps>"`. The agent's message says `→ Done`, `→ Done; in their own words: …`,
  or `→ not ticked Done; in their own words: …`, so words alone never read as done. Apps from before the kind show it
  as a single choice of Done, which still gives an answer the kind takes. The skills now say a step is `--done`.
- **Where it lives now:** `crates/fleetlayer-protocol/src/forms.rs` (`FormKind::Done`), the questions plugin's skill
  and docs/plugins/questions.md; it belongs in the guide on working with agents day to day (asking you things
  without stopping them).
