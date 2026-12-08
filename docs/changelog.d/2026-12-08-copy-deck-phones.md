- **The phone apps and Fleetlayer Approve style an approval's sentence the way the dashboard does.** The iPhone,
  Android and Mac apps read the approvals API's `parts`. They show names in the app's font, the computer in the
  secondary colour and code in mono. An app talking to an older control plane falls back to the plain `line`. The
  buttons are "Approve" and "Deny" on every surface. Before, the phones said "Refuse". A row in the Approvals list no
  longer repeats who's asking under the sentence, which already names them. The Face ID or Touch ID prompt is the
  sentence alone, with no "… wants:" in front.
- **A machine acting as itself reads as one.** A request from a node itself, or from a session with no tab to act
  under, now starts "The machine laptop wants to …", the same words as its "Asked by". Before, it was a bare "laptop",
  which read like a session's name.
- **An approval's own words are marked the same way in all three apps.** The iPhone and Mac apps drop the "In its own
  words" caption: the orange bar beside the agent's text marks it, as on Android. "Asked by" shows only when it names
  someone other than the sentence's subject.
