## An HTML email that looks the same in every mail app

**What it is:** a page sent as an email looked right in a browser and wrong in mail apps. Most mail apps drop a
`<style>` sheet (Gmail keeps only some of it), don't load web fonts, don't read `oklch()` colours, and won't show SVG
or WebP images. Images linked by URL are blocked until the reader allows them, and pages behind a sign-in can't be
fetched by the mail app at all.

**How it was solved:** the renderer writes every style on its element (pulldown-cmark's plain tags get a style each,
in one pass before any markup of its own is added, or the second pass styles its own tags twice), lays the email out
in tables 600 pixels wide, uses the palette in hex, and names Inter first and then Helvetica and Arial. One `<style>`
block holds only a `prefers-color-scheme: dark` override, with classes on the elements, for the apps that read it
(Apple Mail). JPEG, PNG and GIF go inside the email by content ID (`multipart/related` over SMTP and SES' raw API,
inline attachments with Postmark and Resend), up to 7 MB, since Postmark takes 10 MB per message and base64 adds a
third; anything else becomes a link. Mail apps differ enough that the shots in CI (Chromium, light and dark, 390 and
1024) are a floor, not proof: send one to a Gmail and an Apple Mail inbox before changing the layout.

**Where it lives now:** `plugins/pages/src/email.rs` and `plugins/mail/src/provider.rs`; docs in
`docs/plugins/pages.md` (Sending a page as an email) and the guide `docs/guides/daily-report-email.md`. It should
become a guide on sending reports by email from agents.
