- **Sessions at their usage limit no longer fill Needs you (sc-12808).** When every Claude account was spent, each
  session on Claude Code's usage-limit menu became its own "What do you want to do?" item and phone notification, with
  nothing to decide, 17 at once on one fleet. Now that menu is no Needs you item and sends no notification.
  Overview and Sessions show one line while sessions wait: "Claude usage is back at 12:00, in 9 hours. 17 sessions are
  waiting for it." The time is the soonest any account has room by the rotator's own marks (`roomAt` and
  `roomAccount` in `GET /v1/usage/trend`), shown in your time zone. The waiting sessions show "Out of usage", and the
  overflow account's cap item says how many wait for it. The node now tries a waiting session again every five minutes
  rather than every 30, so it carries on within minutes of that time. Docs: usage ("When every account is spent"),
  harnesses, Claude accounts guide, the fleetlayer skill.
