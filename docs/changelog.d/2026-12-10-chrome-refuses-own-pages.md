- **Agents can't use Fleetlayer for Chrome's own pages.** Chrome lets the extension's debugger into the extension's
  own pages (its side panel, manage and connect pages, its service worker), and a script there has the extension's
  rights over every tab. The extension now refuses to take an agent's tab there: opening one, in the tab or a new tab,
  or by a step through its history. A tab that gets there another way (the person, a link) stops being the agent's
  and leaves its group before the agent hears of it. The Target methods that reach past a tab to the browser's other
  targets are refused too.
