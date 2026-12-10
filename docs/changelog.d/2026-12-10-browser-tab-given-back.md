- **Agents keep their tab in the shared browser with the Playwright Extension 0.7.** From 0.7 (released 8 Dec 2026),
  the extension drops a tab whose debugger Chrome detached, even for a moment (a password manager's or another
  extension's frame), and hands it back to the session about 150 ms later. The bridge treated the refusal in between
  as the person having moved the tab, so it gave up at once, and the agent lost the tab: on a browser whose
  extension had updated itself, that happened within a second of loading on many sites. Now the bridge keeps trying
  for as long as it does for any other refusal (ten minutes while the person is at the tab, one minute otherwise).
  When the extension hands the tab back, Playwright doesn't see a second page, and the agent's next step runs in the
  same tab (sc-11973).
