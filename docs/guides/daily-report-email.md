# A daily report by email

An agent writes a page each morning (what shipped, what's stuck, what needs you) and emails it to you, pictures and
all, so the day's report is in your inbox before you open the dashboard. It takes three pieces you may already run:
the [pages service](../plugins/pages.md), the [mail plugin](../plugins/mail.md) and the
[scheduler](../plugins/scheduler.md).

## 1. Turn on pages by email

On the dashboard, open **Access**, and under **Notifications** tick **An agent emails you a page**, then **Save**.
It's yours alone: no agent or admin can turn it on for you, and you can turn it off there at any time. When the
control plane knows the dashboard's address (`dashboard:` in its config), each email links there too (**Stop page
emails**).

## 2. Check the pieces

- **Mail:** the mail plugin runs on one machine of the fleet, with a provider set up ([security emails](security-email.md)
  walks through Gmail and Postmark). The fleet needs your email address: `fleetlayer admin person list` shows it ([giving people addresses](security-email.md#1-give-people-addresses)).
- **Pages:** the pages service has its own address (`base_url` in its config), which the email's links start with.
- **Name the mail plugin:** an admin names it in the access policy, since it receives each page and your address:
  `mailers: ["plugin:mail@<node>"]`. In a fleet several people share, it runs on a machine the fleet itself owns, or a
  rule lets it read pages: `allow: [{who: "plugin:mail@<node>", can: read, to: "page:*"}]`.

Try it by hand from any session: `fleetlayer pages email <space>/<folder> --why "trying page emails"`. It prints who
it went to, and any image that went as a link instead.

## 3. Schedule it

Add an entry to the scheduler on an always-on machine (`~/.config/fleetlayer/scheduler.d/daily-report.yaml`):

```yaml
name: daily report
to: reporter@server
cron: "30 7 * * 1-5"
tz: Europe/London
text: >
  Write today's report as a page in personal/ (date-named folder): what shipped yesterday, what's stuck, and what
  needs me, with screenshots as JPEG. Then email it to me: fleetlayer pages email <space>/<folder>
```

`fleetlayer-scheduler check` shows its next three runs. The session gets the message each weekday at 7:30, writes the
page, and sends it.

## Good to know

- **Images:** JPEG, PNG and GIF go inside the email, up to 7 MB in all; anything else becomes a link to the page.
  Screenshots as JPEG at quality 82 keep the email small.
- **Limits:** an agent may email 20 pages a day, and nobody gets more than 50 a day.
- **To someone else:** `--to <handle>` sends it to another person, once the page is shared with them and they've turned
  pages by email on themselves.
- **The record:** each email is in the audit log as `page.email`, with who sent it and to whom.
