- **An agent can leave a page that keeps its main thread busy.** Fleetlayer for Chrome checked each tab's frames
  before every agent command, and waited for a busy page to answer. Now it waits one second at most, so the agent's
  navigation reaches Chrome.
- **Navigations that never start are explained and monitored.** Chrome holds up every page of a site while one page
  of it keeps its process busy. The agent's timeout now says what to do: close the stuck tab, then ask the person.
  Three such timeouts in a row turn the node's health red.
