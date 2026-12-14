- **An agent sent to the fleet's sign-in hears why at once.** When a site's sign-in in the shared browser expires, the
  site redirects the agent's tab to the fleet's sign-in service, which the browser guard refuses. The agent used to
  wait out Playwright's 30-second timeout and saw only "Execution context was destroyed". It can now read the guard's
  own page in that tab, which says what happened and what to do. The fleet's pages themselves stay refused. That page
  also no longer asks for fonts it isn't allowed to load.
