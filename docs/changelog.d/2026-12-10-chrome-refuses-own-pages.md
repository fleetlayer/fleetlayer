- **Agents can't use Fleetlayer for Chrome's own pages.** Chrome lets the extension's debugger into the extension's
  own pages (its side panel, manage and connect pages, its service worker), and a script there has the extension's
  rights over every tab. The extension now refuses to take an agent's tab there, in the tab, in a new tab or by a
  step through its history, and lets an agent open only web pages (http, https), data and about:blank. A tab with
  one of those pages anywhere in it, put there any other way (the person, a link, a frame), stops being the agent's
  and leaves its group before the agent hears of it. The Target methods that reach past a tab to the browser's other
  targets are refused too.
- **An agent's first tab is a new blank tab.** It used to be the connect page sent to about:blank, which Chrome
  treats as coming from the extension: script in it could frame or open the extension's own pages.
