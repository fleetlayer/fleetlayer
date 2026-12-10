- **The mail plugin sends emails the fleet asks for, images inside.** Besides the emails it sends when something
  happens, `fleetlayer-mail` now takes an email the control plane already allowed (the first will be a page sent as
  an email), checks it the way a provider would, holds 50 a day per person, and sends it with its images inside, over
  SMTP, Postmark, Resend or SES. [Mail](plugins/mail.md#emails-the-fleet-asks-for).
