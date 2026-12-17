# Pages

Pages are for people to look at: QA screenshots, reports, mock-ups, decision write-ups. Any agent or script that can
write files makes one (Claude, Codex, Gemini, Pi, a shell script), as a plain folder in a synced, backed-up vault.
`fleetlayer-pages` hosts whatever is in the folder: there's no publish step and nothing to build. It replaces vendor
"artifacts", which open only for the account that published them. The same service hosts [apps](apps.md): interactive
HTML and JavaScript, each on a subdomain of its own.

## Spaces and addresses

A **space** is one folder of the vault, readable by the people the policy names. Each page is a folder in it:

```
<space folder>/
  .fleetlayer-space             the marker that says the folder is really there (see Monitoring)
  2026-11-27-signing-flow-qa/
    index.md
    img/
      desktop-light.jpg
      phone-dark.jpg
```

A page's address follows from its path: `https://<pages address>/<space>/<folder>/`. `https://<pages address>/<space>/`
lists the space's pages, newest first, and `/` lists the spaces you may read. There's no command to print a link: the
agent that wrote `personal/2026-11-27-signing-flow-qa/` knows its address.

Folder names: start with the date (`2026-11-27-`) so the list sorts by it, then a short name in lower case with
hyphens. A folder without a date is dated by its last change. Folders and files starting with `.` or `_` are never
served, except `_` ones in [a static site](#a-static-site).

## The page format

### `index.md`

```markdown
# Signing flow: QA on the new editor

What this shows, from when and from where, in one paragraph: this paragraph is the page's summary in the list.

> [!WARNING]
> The phone layout clips the signature box below 360 pixels.

## Desktop

![Light, 1440 wide](img/desktop-light.jpg)
![Dark, 1440 wide](img/desktop-dark.jpg)

## Phone

![Light, 390 wide](img/phone-light.jpg)
![Dark, 390 wide](img/phone-dark.jpg)

| Screen | Light | Dark |
|---|---|---|
| Editor | passed | passed |
```

- **The first line is `# Title`.** The first paragraph after it is the summary, shown under the title and in the list.
- **Images:** `![Caption](img/shot.jpg)`. The alt text is the caption. Images on consecutive lines (no blank line
  between them) make a **gallery**; tall images (phone screenshots) get narrower columns. An image in a paragraph of
  its own is shown at its own size, up to the page's width. An image inside a sentence stays inline. Every image opens
  in a lightbox (arrow keys move between the page's images, Escape closes); without scripts it opens the file.
- **Audio and video:** the same line with a sound or video file plays it in place: `![Calm voice](voices/calm.mp3)`
  is a player with its caption as the label, and audio lines together make a column of labelled players to pick from.
  `![The demo](demo.mp4)` is a video with its controls, sized like an image. Neither plays by itself. Audio is mp3,
  m4a, aac, wav, ogg, opus or flac; video is mp4, webm, mov or m4v. Inside a sentence either is a link to its file, and
  a page sent as an email links to them. Under each player, **Download** downloads the file, so a phone can keep it (on an
  iPhone: Download, then Save Video). Opened on its own, a video or audio file plays in
  the browser's own player.
- **Callouts:** a block quote that starts with `[!NOTE]`, `[!TIP]`, `[!IMPORTANT]`, `[!WARNING]` or `[!CAUTION]`
  (GitHub's alerts). A plain block quote is a plain box.
- **Tables, lists, task lists, code blocks, strikethrough and footnotes** are ordinary GitHub-flavoured Markdown. A
  table or code block wider than the screen scrolls sideways inside itself, so on a phone you swipe it to see the rest.
- **Links:** `https://`, `http://` and `mailto:` links, `#anchors`, and relative links to files in the page's folder or
  to other pages in the same space (`../2026-11-20-first-round/`). Any other scheme (`javascript:`, `data:`) becomes
  plain text. A bare `https://…`, `http://…` or `www.…` address becomes a link by itself, as on GitHub (without the
  full stop or bracket after it), except in code; the page's chat does the same.
- **No raw HTML and no scripts.** HTML in Markdown is shown as text. For a chart, render an image.
- Images are files in the page's folder: JPEG (quality about 82) for screenshots, PNG where it matters, SVG, WebP,
  GIF, AVIF. Images from other sites aren't loaded.
- **Who made it**, for the page's [chat](#chat): frontmatter above the title, which isn't shown. `session` is the
  agent's address (`fleetlayer me` prints it). The title rule reads "the first line after the frontmatter".

  ```markdown
  ---
  session: review@server
  ---
  # Signing flow: QA on the new editor
  ```

  `chat: off` instead says the page has no chat, on purpose (`<meta name="fleetlayer-chat" content="off">` in a
  mock-up): nobody's asked to name a session, and nobody can post in its chat.

### `index.html`, for a mock-up

When the page itself is the thing to look at (a design mock-up with its own layout and CSS), put `index.html` in the
folder in place of `index.md`. It's shown in a sandboxed frame under the app's header, and reloaded when its files
change.

- HTML and CSS only: no `<script>`, no `on…=` attributes, no `javascript:` links. The frame has no `allow-scripts`
  and the file is served with a policy that forbids scripts, so nothing would run anyway.
- No `rel="opener"` on a link. A link opens a new tab without a way back to the page unless it asks for one, and with
  it the site it opens could replace the mock-up in its frame.
- Its own files (CSS, images, fonts) by relative path from the page's folder. Nothing from other sites.
- A `<title>`: it's the page's title in the list. `<meta name="description" content="…">` is its summary.
- `<meta name="fleetlayer-session" content="review@server">` names who made it, for its chat. A mock-up's
  chat takes no quotes: its frame runs no scripts, so text selected inside it can't be sent.

#### A static site

A built static site (a blog preview from Astro, Hugo, Docusaurus and the like) is an `index.html` page with more
files: copy the build into the page's folder.

- **Set its base path** to the page's address, `/<space>/<folder>/` (Astro's `base`, Hugo's `baseURL`), or use
  relative links: an absolute link such as `/_astro/a.css` points outside the page.
- **Its `_` folders** (Astro's `_astro/`) are served when the folder has an empty `.nojekyll` at its top, the file
  GitHub Pages reads for the same reason (Docusaurus writes one). Without it, `_` names stay private, as everywhere
  else. Hidden (`.`) files are never served, `.nojekyll` included.
- **A folder inside it** (`…/blog/post/`) shows its `index.html`; without its slash, it's redirected to it.
- **No scripts**, as for every page: pages share one origin, so a page's script could read every other page its
  viewer may. A site that needs scripts is an [app](apps.md), on an origin of its own.
- `fleetlayer pages push` sends `.nojekyll` and the `_` files with the rest, and a later push without `.nojekyll`
  takes them away.

### Problems are shown on the page

The service checks every page as it shows it and lists what's wrong in a box at the top, and the space's list marks
the page:

- no `# Title` on the first line, or no summary paragraph after it (`<title>` for HTML);
- where chat is on, no session named (`session:` in the frontmatter, `<meta name="fleetlayer-session">` in HTML) and none
  pushed it, so nobody can chat about the page (unless it says `chat: off`);
- an image or link to a file that isn't in the folder, or a path that points outside the space's folder;
- raw HTML in Markdown (shown as text);
- in `index.html`: a script, an `on…=` attribute, a `javascript:` link, a `rel="opener"` link, or a file from another
  site;
- an image over 5 MB (audio and video have no cap);
- neither `index.md` nor `index.html` in the folder.

Agents check their page by fetching it (the problems box has `id="problems"`). An agent that can't sign in checks the
folder against the list above. `fleetlayer pages push` prints the same problems.

## Live

An open page updates by itself within about a second of its files changing, and a space's list within a few seconds:
the service checks the folders it's showing (polling, not filesystem events, which miss writes made on the other side
of a network or virtual-machine share) and tells the browser over server-sent events.

Replacing a file under the same name works too: links to the page's own files carry a version (`img/a.jpg?v=…`, from
the file's size and modification time), and a mock-up's frame one from its whole folder, so a new screenshot gets a new
URL and the browser fetches it instead of showing the copy it already has. Keep writing the files you link as they
are: the version is added when the page is shown.

## Editing

A Markdown page can be changed from the browser: **Edit** in its bar opens its `index.md` beside a live preview of the
page (drag the line between them to resize). On a phone, **Source** and **Preview** switch between the two, and Save
stays at the top. Click a paragraph, picture or table in the preview to jump to it in the source. Paste or drop a
picture (PNG, JPEG, GIF or WebP, up to 10 MB) and it's saved in the page's `img/` folder, never over a file already
there, with its link put in where you are. **Save** (or Ctrl-S, ⌘S) writes the page and keeps the version before it in
its [history](#history); **Cancel** leaves it as it was. Mock-ups (`index.html`) and apps aren't edited here.

**The page's agent stays in the loop.** When you start editing, the agent the page names is told, in the page's chat
and as you, that you're editing and that it shouldn't change the page meanwhile. When you save, it's told what
changed (the diff, or for a long one, that it should read the page again); when you leave without saving (Cancel, or
closing the tab: after two minutes without the editor it counts as left), it's told nothing changed. This needs [chat](#chat)
set up and you allowed to ask the agent; editing works without it.

**Nothing is lost when two change it at once.** If the page changes on disk while you edit (its agent wrote it,
another machine synced), a banner says so: **See the change** shows it, and **Merge into my draft** brings it into
yours. A line you both changed is marked `<<<<<<< yours` … `>>>>>>> the page's`; choose what to keep before saving.
Saving a page that changed since you started is refused until you merge.

**Who may edit:** the space's owner, and anyone the policy lets `write` on `page:<space>/<folder>`, asked of the control
control plane (and so audited) when they start and each time they save. A share can grant it for one page: tick **Can change
the page themselves** when [sharing it with someone](#sharing-a-page-with-people). Editing needs a person signed in,
never the login key. Requests carry a token from the sign-in's cookie and must come from the page itself, as the
chat's and the Share pane's do.

## History

Every version of every page is kept, whoever changed it: an agent writing the folder, a sync from another machine, a
person restoring an old version. A page's **History** button lists its versions, newest first, with when, who and
what changed; open one to see its text's changes and **Restore** it. A restore is a new version, so it can be undone
too.

- **How:** every 10 seconds the service looks at each page's files (names, sizes, change times; a file is read only
  when those change). A change is recorded once the page has held still for one look, so a page written with its
  pictures makes one version; a page that keeps changing is still recorded every minute.
- **Who:** a person's change is recorded with their name. A change seen on disk says "changed on disk", with the
  session that likely made it: the one that pushed the page, or the one its `session:` names.
- **Where:** in the service's state folder (`history/`), never in the vault, so nothing extra syncs to phones or the
  search index, and an agent writing the vault can't change what's kept. Each file's contents are stored once,
  compressed, however many versions share them. Files over 50 MB, hidden files and symbolic links aren't kept.
- **Kept forever.** Nothing removes a version by itself. The History page shows how much the space's history takes,
  as does the service's status (`fleetlayer readings plugin.status`: `historyBytes` by space, every minute), and
  `/healthz`, the heartbeat and the node's health fail when the disk it's on runs low (under 1 GB or 5% free).
- **Who may restore:** the space's owner, and anyone the policy lets `write` the page (`page:<space>/<folder>`),
  asked of the control plane, which audits it. Restoring needs a person signed in, never the login key. Anyone who
  may read the page may read its history.

## Chat

Each page can have a chat with the agent that made it. Select text and choose **Chat about this** (on a phone, the
button appears at the bottom of the screen), type, and press Return: the agent gets your words with the quote and where
it is in the file, makes the change if you ask for one, and answers in a sidebar beside the page. The page updates as
it changes. The **Chat** button in the bar opens and closes the sidebar, with a dot when there's an answer you haven't
seen. With the sidebar open, a selection shows as "Quoted text: …" above the box and goes with your next message.

On a phone the chat covers the page and keeps its box just above the keyboard, with the newest message in view; Chat
about this opens it with the quote above the box. The bar shows the page's title and the buttons as icons.

The sidebar shows the agent as **Idle**, **Working**, **Needs you in its terminal** (it's waiting on a question there)
or **Offline**. A message sent while it works goes straight in: Claude Code queues it and takes it in at its next step,
as it does what you type ahead in its terminal. An agent that doesn't queue, or one waiting on a question, gets it
when it's free ("Waiting to send" until then). While it works, a **Stop** button sits beside Send: it stops the
agent's turn as Esc in its terminal would (checked as your `attach` on the session), and a message waiting for it
goes the moment it's idle. Offline shows
when it stopped and a **Resume** button, which starts the same session again with its conversation. Resume uses the
session ID the fleet last showed at that address, never one a page names; a session the pages service never saw
running can't be resumed from the page.

What the agent receives, typed into its session as you:

```
From a page: [personal/2026-11-29-signing-qa, index.md line 13, under "Desktop", quoted: "The phone layout clips the signature box"] Fix this for 320 pixels too.
```

- **Your words are yours to the agent.** They go in through [say](../access-control.md), as the signed-in person, so
  a change you ask for counts as yours, approvals included. When the agent's machine isn't yours (a page shared
  with you, a team's agent), your message reaches it as `From <your name> (a page's chat): …`, so it knows who's
  asking. The line is built by the pages service from the file on
  disk, never by the browser: it finds the selection in the block it came from and writes the file, the lines and the
  heading itself. A selection from a block that's no longer in the file (the page changed since) is refused, and you
  select it again; one it can't find word for word in its block (across a footnote mark, say) is sent with the
  block's place, as `near index.md line N`.
- **Long messages and attachments.** A message is up to 10,000 characters, and from 9,000 a banner above the box
  counts them. Past the limit, Send waits, and the banner offers **Send as a file**, which turns the text into
  `message-<date>-<time>.txt`. A paste that would go past the limit is never cut short: it's attached as
  `pasted-text-<date>-<time>.txt`, and what you'd typed stays. The paperclip beside the box attaches pictures and
  files, as do pasting and dropping them on the chat. You see each one before it goes and can take it back. They
  reach the agent as they do from the phone and the dashboard: through say, only to a session whose node says it
  takes them, at most 4 pictures and 4 files, 5 MB each and 8 MB together. Each picture is redrawn in your browser as
  a JPEG of at most 2,048 pixels a side, which leaves its metadata (where it was taken, the camera) behind. A file
  goes as it is, under a safe name. While a message waits, its attachments wait in the pages service's state folder,
  never in the vault, and they're deleted once it's sent. A message whose line breaks would take it past what one
  line holds goes as `message-<date>-<time>.txt` too, with a line saying so. Attachments go to the page's agent only,
  never with a message to people.
- **The quote** travels in the same line, up to 300 characters, JSON-quoted so it stays one line (curly quote marks
  and line separators become plain ones, so a page can't make its quote look closed). The agent reads a longer one in
  full with `fleetlayer pages chat`. In a space marked `untrusted`, or on a page pushed by an agent that
  reads outside input, the quote is marked as outside data: you chose it, but its words aren't yours.
- **Who the page's agent is:** its frontmatter ([above](#indexmd)), or, for a page sent with `fleetlayer pages push`,
  whoever pushed it (recorded by the pages service in its own state folder, from the caller the control plane
  checked; the frontmatter wins). Agents can write the vault, so frontmatter alone is only a claim. The service
  believes the page's session when one of these holds, and otherwise the page gets a problem in its box and no chat:
  1. it pushed the page;
  2. the space lists it in `sessions:` (`["*@triage"]`, `["review@server"]`); a list decides alone;
  3. the space isn't marked `untrusted`, lists no sessions, nobody else pushed the page, and the access policy lets
     that session write the page without asking.

  So in an `untrusted` space, only listed sessions and pushes get a chat, and a page can't point your words at a
  session of its choosing. List each space's sessions when the policy asks before agents write pages (the default
  for a fleet with approvals).
- **Who may chat:** everyone who may read the page sees its chat and can tag people in it; someone who may only read
  sees just what they wrote and what was addressed to them, never the conversation with the agent. Asking the agent needs
  `attach` on its session (by default, the person whose machine the session runs on) or a page shared with you for
  asking; for anyone else the box says to tag someone instead. Saying something is checked again by the control plane
  as your `attach` and recorded in its audit log with the exact line; Resume is checked as your `start` on the session.
- **Tagging a person.** A message that starts with `@handle` ("@david can you look at this line?") is for those
  people: it stays in the chat, they're told (a Slack direct message, with the [Slack plugin](slack.md)'s
  `tell_people: true`), and the agent never gets it; its history shows only that there was a message between people. A mention
  further in ("ask @david first") goes to the agent as usual, and the person is told too, as are people an agent names
  in its reply. Only someone who may read the page is told: for anyone else the chat says so, with **Share it with …**
  when you may share the page. Under each such message, the chat says who was told.
- **Agents answer** with `fleetlayer pages reply <space>/<folder> "…"` (Markdown, up to 8,000 bytes), allowed by the
  same right as `pages push` (`write` on the page), and read the history with `fleetlayer pages chat <space>/<folder>`
  (`read`). Replies are limited to 20 a minute per session. A reply from a session other than the page's own says so,
  and one from a session that reads outside input (the policy's `untrusted:`) is marked as outside data, in the
  sidebar and in `pages chat`. Replies show without raw HTML or images, and with links only to http, https and mailto.
- **History** is kept by the pages service in its state folder, never in the vault, so an agent writing files can't
  put words in your mouth. Up to 1,000 messages a page; up to 30 waiting at once; a message still waiting after a day
  is given up on, and says so. Before a waiting message goes, the page must still name that session, believed; signing
  out drops what you left waiting.

### Reviewing audio and video

Each audio or video player on a page with a chat has a **Review** button. It opens the file on a screen of its own
(the page's address with `?review=<file>`, so a refresh keeps your place), with the chat still beside it. You comment
at moments in the file, and the comments go to the agent together as one message.

- **Comment at the playhead.** Type in the box under the timeline, or press <kbd>C</kbd>, and the comment is pinned to
  where the player is. <kbd>I</kbd> and <kbd>O</kbd> set the start and end of a range, as does a drag along the
  timeline. <kbd>Space</kbd> plays and pauses, <kbd>J</kbd> and <kbd>L</kbd> jump 5 seconds, and <kbd>,</kbd> and
  <kbd>.</kbd> step one frame.
- **Mark the frame.** On a paused video, draw a point, a box or a circle on the picture. The frame goes to the agent as
  a picture with the mark drawn on it, and the mark's place goes in words too ("box at x 20%–45%, y 30%–60%"). A
  session takes at most 4 pictures with one message, so marks past the fourth go in words only, and the screen says so.
- **Drafts stay in your browser** until you press **Send review**, so you can leave and come back. You can edit or
  delete a comment before it goes; a deleted one can be put back.
- **What the agent receives** is one line, built by the pages service from the comments, never by the browser:

  ```
  From a page: [personal/2026-12-01-launch-video, review of "cut-2.mp4", round 2, 2 comments] Close, two things. ⏎ 1. 0:04.2: Starts too early. ⏎ 2. 0:31.0, box at x 20%–45%, y 30%–60% (picture 1): Line this up with the column.
  ```

  A review that's too long for one line goes as a text file, as a long message does. The service checks the file is
  one of the page's own audio or video files, and allows up to 50 comments of 2,000 characters each. A review goes to
  the page's agent only, never to people, and in the chat it shows as a card whose times open the review there.
- **Rounds.** Each review you send of a file is its next round. Under your drafts, the review screen lists the earlier
  rounds, newest first. Each one shows which comments the agent has done.
- **Done marks.** The agent marks the comments it has dealt with in its reply:
  `fleetlayer pages reply <space>/<folder> "…" --done 1,3`. The numbers are the newest review's, unless `--file` and
  `--round` pick another. The card in the chat counts the comments done, and the reply says which ones.
- **New cuts.** An agent makes a new cut by writing it over the old file under the same name. The page's history keeps
  the earlier cut (files up to 50 MB), so a round about it is marked **Earlier cut**. Clicking one of its times plays
  that cut. A line above the player says so and takes you back to the current cut, where new comments always go.
- **Audio** shows its waveform along the timeline.

To turn it on, give the pages service a `speak` token and the `event.subscribe` grant (it follows `session.status`,
subscribing as soon as its node links to the control plane, even when that's after it starts; without the grant it
reads the fleet every 10 seconds instead). The statuses only tell it when to deliver, so the plugin says events merely
inform it (`events_informational`), and a node whose control plane is
[untrusted](../access-control.md#what-an-untrusted-control-plane-cant-make-a-node-do) still passes them on:

```sh
fleetlayer admin token add pages-chat --scope speak       # on the control plane; shown once
```

```yaml
plugins:
  - name: pages
    command: fleetlayer-pages
    grants: [access.check, event.subscribe]
    config:
      # … as below, with signin set
      control:
        url: https://control.example
        token_file: /etc/fleetlayer-pages/speak-token    # 0600, readable by this service's user only
      state_dir: ~/.local/state/fleetlayer/pages             # the default: pages' history and chats
```

> [!IMPORTANT]
> A `speak` token does four things and nothing else: says something in a session (with pictures and files) and presses its Stop, only from a
> page's chat (`page` names a page the person may read; never send-now), and resumes one, as the person it names (any
> member the policy lets attach to or start that session, without a fresh passkey), shares pages with
> people as that person (decided by the policy, as theirs), and reads the fleet's sessions. It can't decide approvals or read events, people or the audit log, unlike a `delegate` token. The pages
> service already runs under a Unix user of its own; keep the token file where no agent can read it. The service
> refuses a token file others can read. Chat needs sign-in through Fleetlayer (`signin:`), so `fleetlayer up`'s laptop
> setup, which uses the login key, has none.

**Encrypting what people say end to end.** With `say.seal` in its grants and the policy naming it in `act_for_people`
(`plugin:pages@<node>`), the service's node encrypts each message, its pictures and its files to the session's node
and signs it before it goes to the control plane, which passes it on unread ([People's messages](../envelopes.md#peoples-messages)). The
session's node takes it only from a node anchored at the sign-in service that may speak for that person. Chat waits for
the session's ID before sending. A message goes in the clear only when nothing shows the session's node takes encrypted
messages (without the grant, say). Once this service's node has encrypted a message to a machine, it never sends that
machine one in the clear: when encrypting fails, nothing is sent, and the chat says why.

## Sharing a page with people

A page stays private unless something opens it. To show one page to someone who signs in here (a teammate, say), share
it with them: they can open that page, its files and its live updates, and nothing else of the space.

- **The Share button** in a page's bar opens the pane. Under **People**, type their handle (suggestions come from the
  people you may share with), optionally pick when it ends (a day, a week, 30 days), and press **Share**. They're told
  by whatever notifier the fleet runs (the [Slack plugin](slack.md#telling-people-of-mentions-and-shares) sends a
  direct message: "Nathan shared “QA results” with you", with the link; [Events](../events.md#people-mentions-and-shares)).
  The pane also shows the page's address to copy and send them: it's the page's own address, and it opens once they
  sign in. Each
  person it's shared with is listed with who shared it and until when, and **Remove** ends it.
- **Can change the page themselves** lets them [edit](#editing) it too (`write` on that one page), only while the share
  lasts and while you may change it yourself. Sharing again without it takes it away.
- **They find it** on the front page, under **Shared with you**. A share opens one page, never the space's list:
  following the space's name at the top of the page shows them "Not here".
- **The control plane keeps the shares, and decides them.** Sharing is the `share` verb on `page:<space>/<folder>`,
  asked as you and recorded in the audit log with the reason ("Share personal/… with david"). By default the person who
  owns the space may share its pages. A share lets them `read` that page only where no rule decides it: an explicit
  `deny` or an `only` list in the policy still keeps them out. It ends at its time, when someone removes it, as soon
  as whoever shared it may no longer share the page, and when the page's folder goes (the service checks every few
  seconds, so a folder made again under the same name isn't shared). A page they have open stops at its next check, within a
  minute; **Remove** in the pane takes effect at once. Admins list and remove shares with `fleetlayer admin shares`
  ([access control](../access-control.md)).
- **Can ask this page's agent for changes: it acts with your agent's access.** Tick it under People and the person
  may also chat with the page's agent, through this page's chat only, to ask for changes. Their messages reach it named
  ("From David (a page's chat): …"), and it carries them out with your agent's tools, so tick it for someone you'd let
  ask your agent for that. It's a second share beside the first (`chat`), for the session the page names when you share it
  (a page later pointed at another session doesn't carry it): it holds while you may still share the page and talk to
  that session yourself, it never overrides a rule about the person, and **Remove** ends both.
- **Agents can share too**, when the policy lets them (`fleetlayer pages share <space>/<folder> --with <handle>`). With
  Fleetlayer's default approvals, each share an agent makes waits for the person's approval. `--chat` and `--edit` do
  what the pane's two options do; `--edit` only while the agent may change the page itself.

It needs the same `control:` setting as [chat](#chat) (the service asks the control plane as the signed-in person) and
sign-in through Fleetlayer. Without `control:`, the pane has only the link below.

## Sending a page as an email

An agent can email a page to its person, or to someone else who may read it, as an HTML email: the page's title,
summary and body laid out for mail apps, its JPEG, PNG and GIF images inside it, and one button, **Open the page**.

```bash
fleetlayer pages email <space>/<folder> [--to <handle>] [--subject "…"] --why "the daily report"
```

- **Only to someone who said yes.** Each person turns it on for themselves, under **Notifications** on the dashboard's
  Access page (**An agent emails you a page**). It's off until they do, and no agent or admin can turn it on for them.
- **To someone who may read the page.** Without `--to`, it goes to the person the agent's machine belongs to. With
  `--to`, the page must already be open to them (share it first). The address is the one the fleet has for them; the
  agent never sees it.
- **Asked like any other action.** It's the `email` verb on `page:<space>/<folder>`, so the access rules decide and
  can ask the person first or want a reason; each one goes in the audit log (`page.email`, with who it went to). An
  agent may send 20 a day, and nobody gets more than 50 a day, whoever sends them.
- **Images:** JPEG, PNG and GIF go inside the email, up to 7 MB in all. Any other image (SVG, WebP), and any past
  that, becomes a link to the page, and the command lists them. Screenshots saved as JPEG at quality 82 keep an email
  small. Links to the page's files and to other pages become full addresses.
- **Markdown pages only.** A page made of HTML (`index.html`) is refused: send its link instead.
- **What it needs:** the [mail plugin](mail.md#emails-the-fleet-asks-for), named by an admin in the access policy
  (`mailers: ["plugin:mail@<node>"]`), and this service's own address (`base_url`), which the email's links start
  with. In a fleet several people share, the mail plugin reads the page, so it runs on a machine the fleet itself
  owns, or a rule lets it read pages (`allow: [{who: "plugin:mail@<node>", can: read, to: "page:*"}]`).
- **`email` reaches no further than `read`:** the agent must be able to read the page too.

`fleetlayer-pages email-preview <space folder> <page folder>` prints the email a page becomes, images inside, for a
browser to show; `--demo` shows a made-up one.

## Sharing a page with a link

Every page is private to the people the policy lets read it. To show one page to someone else (a client, a friend, a
public bug report), share it: anyone with its link can see that page, and nothing else.

- **The Share button** in a page's bar opens the pane. Turn on **Anyone with the link**, optionally pick when the link
  expires (a day, a week, 30 days), and copy the link. The space's list marks shared pages **Shared**.
- **The link is shown once**, when it's made: only a hash of it is kept. To copy it again, make a **New link**, which
  replaces the old one (that stops working).
- **Turning it off** stops the link at once. An expired link stops by itself, and so does a link whose page folder is
  removed (a folder made again later under the same name stays private) or whose sharer may no longer share the page
  (checked every minute; an approval that's waiting or has lapsed doesn't count as losing it, only a refusal or a
  plain no).
- **It's the live page**, not a copy: an agent's change to the page shows on the link too. Share a page whose folder
  you're happy for anyone with the link to see as it changes; make a dated copy for a fixed version.
- **Only a person shares**, signed in through Fleetlayer. Sharing is a `share` on `page:<space>/<folder>`, so by default
  the person who owns the space (a team's members only read theirs unless a rule lets them share). Agents never sign
  in to pages, so no policy can let one make a page public: an agent that wants a page shared prepares it and asks you,
  with its folder. The decision is in the control plane's audit log with the reason ("Share personal/… with anyone who
  has the link"), and the pages service appends every share and unshare to `shares.log` in its state folder. Whoever
  shared a page can always stop sharing it. In a space marked `untrusted`, the pane asks you to read the page first: its
  agent reads text strangers wrote.

### What the link shows

The shared page lives on a listener of its own (`public:`, below), on its own address, which you put on the internet
through a tunnel or proxy. It serves only shared pages:

- `/s/<token>/`: the page, rendered like in the app but without the bar, its problems box or chat. A mock-up's
  `index.html` is served as it is, sandboxed.
- `/s/<token>/<file>`: only the files the page refers to (its images and linked files; a mock-up's stylesheets, fonts,
  images and HTML files, and what those refer to in turn), of the kinds a page shows (images, CSS, fonts, PDF, video,
  plain text, HTML), inside the page's folder. A log left beside the page that it doesn't link isn't served, whatever
  its name. Never `index.md` itself, hidden (`.`) or private (`_`) files, scripts, JSON or other data, and nothing from
  another folder. Links to other pages in the space don't work there. Files stream, with byte ranges (videos play in
  Safari), up to 64 at once, and a reader that takes nothing for 30 seconds is cut off. An SVG is served only to load
  as an image (`Sec-Fetch-Dest: image`, a page's `<img>` or a stylesheet's `url()`), never opened on its own, and not
  at all if it has a document type, entities or a namespaced `meta`.
- **No symbolic links**: the page's folder, its `index.md` or `index.html`, and every file are opened part by part
  without following a link, so an agent that can write the page can't make the link show a file outside it (the
  service's keys, its state). The private app doesn't follow symbolic links under a space's folder either: a page
  folder, `index.md`, image or other file that is a link doesn't show.
- **PDFs** open in the browser's viewer, outside the sandbox (viewers don't open in one). A PDF's own JavaScript can
  read its address, the link included, so from a space marked `untrusted` a PDF is a download instead.
- `/healthz`: `ok`, or 503 with no details when a space's folder or the shares file can't be read.

Everything else answers the same 404, whether the token never existed, expired or was revoked. No sign-in, no space or
page lists, no apps, no chat, no directory listing, no cookies, and no redirect into the private app. Every answer
carries `Content-Security-Policy` without scripts (`script-src 'none'`, sandboxed for files and mock-ups),
`X-Robots-Tag: noindex` (and `<meta name="robots" content="noindex">` in the page), `Referrer-Policy: no-referrer`
and `Cache-Control: private, no-store`, so a CDN in front keeps no copy of a page once it's unshared. A mock-up's own
referrer settings (`<meta name="referrer">`, `referrerpolicy=`) are taken out, so a click never tells another site the
link. Any other method or a malformed address is the same 404 too.

Tokens are 32 random bytes in base64url (256 bits). Rate limiting is the tunnel's or proxy's job; each request reads
one page's files and nothing more.

### Turning it on

```yaml
plugins:
  - name: pages
    command: fleetlayer-pages
    grants: [access.check]
    config:
      # … as below, with signin set
      public:
        listen: 127.0.0.1:7671                    # its own port: what the tunnel or proxy points at
        base_url: https://share.example.com       # the address people open; links are <base_url>/s/<token>/
      state_dir: ~/.local/state/fleetlayer/pages  # the default: shares.json and shares.log live here
```

`public.base_url` is its own address, never the private site's, and `public.listen` its own port. `state_dir` must
belong to the service's user, be writable by nobody else and sit outside every space's folder (whoever could write
`shares.json` could add a link of their own), or the service won't start. With sharing on, the private site refuses
a request that came through Cloudflare (it carries `CF-Connecting-IP`), in case the tunnel points at the wrong port. If
the private site is itself reached through Cloudflare (behind Cloudflare Access), set
`public.private_behind_cloudflare: true` to turn that guard off. Point only that
port at the internet, never `listen`. With Cloudflare: a tunnel (`cloudflared`) with one public hostname,
`share.example.com`, to `http://127.0.0.1:7671`, and an uptime check on `https://share.example.com/healthz` from
outside. A tunnel or proxy that passes only some paths needs just `/s/*` and `/healthz`: a shared page's stylesheet
and icon are under `/s/_/` too. Every answer, a 404 included, says `Cache-Control: private, no-store`, so a CDN in
front never keeps a revoked page or a miss. Sharing needs `signin:` (only a person signed in through Fleetlayer shares), so `fleetlayer up`'s laptop
setup, which uses the login key, has no Share button.

## Running it

A Fleetlayer plugin with its own role, run like the AI auth hub: by a node on an always-on machine, under a Unix
user of its own, behind a private HTTPS proxy.

```yaml
plugins:
  - name: pages
    command: fleetlayer-pages
    config:
      listen: 10.0.0.5:7670                     # behind a private HTTPS proxy, never the internet
      base_url: https://pages.example           # the site's own address; needed for apps
      apps_domain: apps.example                 # optional: apps at <app>--<space>.apps.example (docs/plugins/apps.md)
      spaces:
        personal: { dir: /srv/pages/personal, title: Personal, owner: "person:alice", apps: /srv/apps/personal }
        triage:   { dir: /srv/pages/triage, apps: /srv/apps/triage, untrusted: true }
      signin:                                   # people sign in through Fleetlayer (docs/plugins/signin.md)
        issuer: https://signin.example
        secret_file: /etc/fleetlayer-pages/signin-secret   # this site's client secret there, 0600
      login_file: /etc/fleetlayer-pages/login   # optional with signin: a key that reads everything; drop it to turn it off
      trusted_proxies: [10.0.0.2]               # whose X-Forwarded-For is believed
      login_hint: "1Password: infra/pages-login"  # optional, shown under the login box; never the key
      heartbeat:                                # optional, Gatus external-endpoint style
        url: https://status.example/api/v1/endpoints/pages/external
        token_file: /etc/fleetlayer-pages/heartbeat-token
```

Under a node, once it's listening the service announces itself (`_fleetlayer.dev/service/listening`, protocol
section 10): its real address (so `listen: 127.0.0.1:0` works), `/healthz`, and the host pattern of its apps relative
to the pages site's domain (`*--*.apps` for `apps_domain: apps.localhost` beside `pages.localhost`), so a gateway
such as `fleetlayer-gateway` routes `pages.<domain>` and every app to it.

`fleetlayer-pages serve <config.json>` runs the same web service without a node (the config's JSON form), for trying
a page format change locally.

Space fields: `dir` (its pages), `title`, `owner` and `tenant` (labels only: pages doesn't read them; who may read a
space comes from the policy's `owners:` and `allow:`, under [Sign-in](#sign-in)), `apps` (its apps folder),
`untrusted` (its agent reads outside input: its apps can't reach other sites and open behind a notice; its pages' chat
speaks only to listed or pushing sessions) and `sessions` (the sessions whose pages these are, for [chat](#chat)).

### Moving it

`fleetlayer move pages <machine>` (or `apps`) moves it to another machine's node with its login key and its apps,
and routes `pages` on this machine's gateway to it ([Moving a piece](../guides/moving.md)):

- **Settings** are the plugin's section of the node's config: nothing about the machine is assumed. The addresses
  (`base_url`, `apps_domain`) and folders are settings; the move rewrites the folders for the other machine's home
  and `listen` for its address.
- **State:** the login file, the state folder (every page's history, chat history, push records, shared pages'
  links) and, with chat, the token file. Shared links keep working after the move; `public.listen` is left as it is, so set it
  for the new machine and point the tunnel at it. Sessions are
  kept in memory, so moving signs everyone out once.
- **The vault folders move with the share**, not with the service: a space folder the other machine already has
  (mounted or synced, with its `.fleetlayer-space` marker) is left alone; one it hasn't is copied.

### Who writes where

Every agent writes straight into its own space's folder. An agent you trust less, with its own Unix user, gets only
its own space (a mounted sub-folder or a synced folder of its own), so the filesystem keeps it out of the others. An
agent with no file sync (a cloud machine on your network with a Fleetlayer node) uses `fleetlayer pages push`, below.

### From another machine: `fleetlayer pages push`

```sh
fleetlayer pages push ./2026-11-27-signing-qa --space personal
# Pushed personal/2026-11-27-signing-qa: 3 sent, 0 unchanged, 0 removed.
# https://pages.example/personal/2026-11-27-signing-qa/
```

Write the page in a folder anywhere, as above, then push it. Any machine with a Fleetlayer node linked to the same
control plane can push, whether or not it has the vault.

- **Only what changed travels.** The command sends a list of the page's files with their SHA-256. The pages service
  asks for the ones that differ, then checks every file it receives before moving any into place, so a push that
  breaks off part-way leaves the page as it was. Files the page no longer has are removed.
- **The same name updates the same page**, so its link stays the same: the name is the folder's name without its date
  (`signing-qa`), or `--name`. A first push makes `<today>-<name>/`. `--new` starts a fresh dated folder.
- **Left out:** hidden (`.`) and private (`_`) files, `node_modules`, and symbolic links. Up to 200 files and 512 MB
  in all, so a 250 MB film fits with its notes. Every machine on the way passes the bytes on as they arrive, so a big
  push takes disk on the pages node but no extra memory anywhere. A push is refused when the files it sends wouldn't
  leave 1 GB free on that node's disk.
  A [static site](#a-static-site) (a `.nojekyll` at its top) sends that file and its `_` files too.
- **It prints the page's problems** (a missing image, no title), the same ones the page shows.
- **Who may push:** it's a `write` on `page:<space>/<name>`, checked by the control plane and recorded in the audit
  log. An agent is asked for by default, and one approval covers its whole space (`page:<space>/*`) for 30 days; a
  fleet that doesn't ask (`ask: []`) pushes straight away. `--why` gives the reason a `justify:` rule asks for
  ([`access-control.md`](../access-control.md)).

How it runs: the pages service tells its node which spaces it hosts (`_fleetlayer.dev/pages/spaces`), and the node
tells the control plane. A push goes from the CLI to its own node, then to the control plane (`link/pages_open`),
which checks it and asks the space's node to receive it (`link/pages_serve`). That node runs
`fleetlayer-pages receive` with its input and output on the stream ([`link.md`](../link.md)). If two nodes host a
space of the same name, the first keeps it and the control plane logs an error.

> [!IMPORTANT]
> The receiver runs as the pages service's user, so that user needs write access to the spaces that accept pushes.
> If the service only reads its spaces (a read-only mount, say), give it a writable view of those spaces only, or
> pushes answer "this space doesn't accept pushes".

### Sign-in

People sign in through Fleetlayer's sign-in service ([`signin.md`](signin.md)) with a passkey, and each person reads
what the access policy gives them:

- **Set it up:** add pages as a client of the sign-in service, named `pages`, with
  `redirect_uris: [https://<pages address>/_/auth/callback]`,
  `post_logout_redirect_uris: [https://<pages address>/_/signed-out]`,
  `backchannel_logout_uri: https://<pages address>/_/auth/backchannel-logout` (so signing out at the sign-in service,
  or everywhere, ends the session here and in apps too) and a `secret_file`. Give the pages plugin the
  same secret (`signin.secret_file`) and the `access.check` grant in the node's config. Then, in the policy, say who
  owns each space and let people in:

  ```yaml
  owners:
    "page:personal/*": person:alice      # alice's own space: she reads it, nobody else unless a rule shares it
    "app:personal/*": person:alice
    "page:family/*": team:family         # the family team's members read it
    "app:family/*": team:family
  allow:
    - { who: team:family, can: [sign_in], to: ["service:pages"] }
  ```

  A tenant's admins may sign in by default, but being an admin doesn't open anyone's pages: like everyone, an admin
  reads their own spaces, their teams' spaces, and what a rule shares.

- **What they see:** a space appears when they may read `page:<space>/*`, a page when they may read
  `page:<space>/<folder>`, an app when they may read `app:<space>/<name>`. Anything else is "not found". The service
  asks its node on each request and remembers the answer for a minute, so taking access away works within a minute.
  If the question can't be answered (the control plane is down), the page says it can't check your access and shows
  nothing.
- **Signing out** here signs you out of the sign-in service too.
- **The login key** (`login_file`) still works beside it, for scripts and for getting in while setting up: one long
  random key, compared in constant time, five failures in 15 minutes lock that address out for 15 minutes. Whoever has
  it reads every space. With `signin` set, drop `login_file` to turn the key off.

Either way the session is a cookie (HttpOnly, Secure, SameSite=Strict) lasting 12 hours, kept in memory.
Sign-in through Fleetlayer needs pages to run under a node (it asks the node about access), so
`fleetlayer-pages serve` accepts only the login key.

<details>
<summary>Advanced: how it signs in</summary>

The authorization code flow with PKCE (S256). The state and nonce are kept by the service for ten minutes, used once,
and the state is tied to the browser that started the sign-in by a cookie. The ID token is checked with
`jsonwebtoken`, pinned to RS256 and to keys from the issuer's own JWKS (found through its discovery document), with
`iss`, `aud`, `exp` and `nbf` checked (60 seconds' leeway) and the nonce compared. The token says who you are
(`sub`, `fleetlayer.dev/tenant`); what you may read is always asked
(`_fleetlayer.dev/access/check {tenant, who: <sub>, can: read, to: …}`).

</details>

### Security

- The app's own page, styles and script are built into the binary; every answer carries a strict
  Content-Security-Policy (scripts and styles only from the service, no framing by other sites), `Referrer-Policy:
  no-referrer` and `X-Content-Type-Options: nosniff`.
- A page's own files are served with `Content-Security-Policy: sandbox allow-same-origin allow-popups
  allow-popups-to-escape-sandbox; script-src 'none'` (plus limits on where styles, images and fonts come from), so an
  SVG or an HTML file opened directly can't run anything. A link with `target="_blank"` opens its own tab, outside
  the sandbox.
  Files are opened inside the space's folder part by part, never through a symbolic link (a linked file is a problem
  on the page and isn't served).
- Markdown is rendered with raw HTML turned into text and links limited to safe schemes.
- Shared pages are served only by the public listener, with no sign-in and no scripts ([Sharing a page with a
  link](#sharing-a-page-with-a-link)); the private site never answers a share link. Share requests, like chat requests,
  are JSON only and need the page's own origin and a token derived from the sign-in cookie.
- Chat requests are JSON only, and need the page's own origin (exactly `base_url`'s) and a token derived from the
  sign-in cookie, sent in a header. The cookie's SameSite=Strict isn't enough on its own: apps live on a sibling
  subdomain, the same "site" to a browser, and run scripts.

### Monitoring

Each space's folder holds a `.fleetlayer-space` file, made when the space is set up. A share that has dropped looks
like an empty folder, so the marker is what tells the two apart. `GET /healthz` answers 200 while every space's
folder and marker can be read and the disk that keeps pages' history isn't nearly full, else 503 with what's wrong.
With page chats on, it also fails once reads of the fleet from the control plane have failed for 90 seconds (longer
than a control plane restart takes), and at once when the control plane refuses the service's token. The heartbeat is pushed every minute,
`success=false` with the reasons in the same case. With sharing on, the public listener's `GET /healthz` answers the
same way without the reasons; check it from outside, through the tunnel, so a tunnel that's down alerts too.

## For agents: the AGENTS.md snippet

Put in your space's real folder for `~/Pages/` (`fleetlayer up` makes `~/Fleetlayer/personal/pages/`) and your pages
address.

```markdown
## Pages for people

To show a person something (screenshots, a report, a mock-up), write a page: a folder in `~/Pages/` (your space's
folder) named `<yyyy-mm-dd>-<short-name>/` with `index.md` (first line `# Title`, then a one-paragraph summary) and
its images in `img/`. Images on consecutive lines make a gallery, alt text is the caption, `> [!NOTE]` /
`> [!WARNING]` make callouts. No HTML, no scripts. Its address is `https://<pages address>/<space>/<folder>/`: fetch
it to check it shows no problems, then give the person that link.
```

The `pages` skill (`plugins/pages/skill/SKILL.md`) is the longer version, and the `apps` skill (`plugins/pages/apps-skill/SKILL.md`) covers apps: the node installs both on every machine ([Tell your agents about Fleetlayer](../guides/agents-know-fleetlayer.md)).
