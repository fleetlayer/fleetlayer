- **Every choice from a list is Fleetlayer's own select, never the browser's (sc-11036).** The dashboard (New
  session, share, people and teams, models), the pages share window and sign-in's Put a secret page draw a field the
  height of the inputs and buttons beside it, with the chevron inset, and a list that opens under it (above when
  there's more room), with the arrow keys, Page Up and Down, Home, End, type-ahead, Enter and Escape, in light and dark.
  The page's own select stays hidden in the form, so forms and scripts work as before, and without scripts it's
  still styled. In the pages share window, the end date for sharing with a person is now the same height as the field
  and the Share button beside it. Every service serves the script at `/_/select.js`; `scripts/lint selects` and the
  pages' tests fail on a select that doesn't use it.
