- **Agents can email you a page.** `fleetlayer pages email <space>/<folder>` sends a Markdown page as an HTML email,
  its JPEG, PNG and GIF images inside, to the agent's person or to someone the page is shared with. Only to people who
  turned it on themselves (dashboard, Access, Notifications: off until they do), as the `email` verb on the page, 20 a
  day per agent, each in the audit log. It needs the mail plugin, named by an admin in the policy's new `mailers`
  list, and the pages service's `base_url`.
  [Sending a page as an email](plugins/pages.md#sending-a-page-as-an-email), and
  [a daily report by email](guides/daily-report-email.md).
