# Design

How Fleetlayer looks, reads and behaves, on every surface: fleetlayer.ai and its docs, the dashboard and the other web
pages, the iPhone and Android apps, and the CLI. Agents read this before they design or change a screen, and run its
checklist before they call one done. Design skills that look for a `DESIGN.md` (Hallmark's pre-flight, for one) treat
it as the locked system: pages share it rather than differ from each other.

The product is a small set of components and a large set of guides. The screens should feel the same way: one idea at
a time, nothing a newcomer has to learn before it's useful, and depth that's there when they look for it.

## The rules in one screen

1. **One idea per screen.** Say what the screen is for in one sentence. That sentence is its headline, and nothing on
   the screen argues with it.
2. **One primary action per screen.** Everything else is a secondary button or a text link.
3. **The real product is the picture.** Screenshots and live demo screens from the frozen-clock demo, never
   hand-drawn cartoons of the product, stock illustrations or mascots.
4. **Subtract first.** A change that only adds needs a reason. Write down what you removed.
5. **Count it.** A change to a flow gives its steps, fields, waits and new words in the commit message. They mustn't
   grow.
6. **The first run and the empty states are designed**, not left to fall out of the full demo.
7. **The reader's words.** The vocabulary below, on every screen a new person sees.
8. **One string, every surface.** The same thing reads the same on the web, both apps and the CLI.
9. **No explaining lines.** No subtitle under a heading saying what the list below is or how it's sorted, and no
    caption saying whose words something is when its place already says it (Nathan, 8 Dec 2026: "I just really hate
    this wordy stuff you keep sprinkling all over my UI").

## Words

A new person meets these words and no others on their first run, the homepage, Start here, the empty states and the
apps' first screens:

| Say | Not (until the person goes looking for it) |
|---|---|
| computer, machine | node |
| your fleet, your account | plane, control plane, tenant |
| session, agent | adapter, harness |
| your phone | device, approver device |
| allow, ask first | policy, grant, rule |
| sign in | identity provider, OIDC, SSO (they're ordinary settings, named plainly where they live) |
| add-on | plugin |

Deeper pages (reference docs, Settings, admin screens, the CLI's admin commands) use the precise terms.

- Labels in the UI, sentences in the docs.
- No marketing adjectives on product screens.
- A system message says what happened and the one thing to do next.

## The system

The tokens live in code, not here: `web/fleetlayer.css` for every web page Fleetlayer serves, and
`site/src/styles/tokens.css` for fleetlayer.ai. They share one palette: cool paper, charcoal ink, one cobalt accent.
Use a token by name. A value that doesn't exist yet goes into the token block first, under a name.

**Colour.**
- **The accent is one signal.** It's for the primary button, links, the selected item and focus. It isn't
  decoration on product screens.
- **Text on the accent blue is always white, in light and dark.** A fill of the accent (the primary button) uses
  `--color-accent-fill` and `--color-on-accent`: in dark mode the fill is a step deeper than the accent links use, so
  white on it reads.
- **The state colours mean state, never decoration.** They are ok (green), warn (amber, for "waiting on you"), bad
  (red, only for failures and destructive actions), off (grey) and rented (purple).
- **Mix state tints in oklab, never oklch.** `color-mix(in oklch, …)` interpolates hue, and amber and the dark surface's
  blue are more than half a turn apart, so the mix goes round through red: a "waiting on you" card came out maroon,
  like an error (8 Dec 2026).
- **Dark mode is designed, not inverted.** Every screen is checked in both modes.

**Type.**
- Inter for text.
- Space Grotesk for headings and big numbers.
- JetBrains Mono only for code: commands, paths, keys and full `<tab>@<node>` addresses in technical views.
- A session's or a machine's name, shown as a name, is in sans: the name in the normal text colour, the machine in the
  secondary grey.
- Never a system font stack (`fleetlayer_web::check_page` fails one).
- Headings are never italic.
- The sizes are the scale in the tokens (`--text-xs` to `--text-2xl`). Marketing pages add display sizes in the
  site's tokens.

**Space and shape.**
- The spacing scale is in the tokens (`--space-3xs` to `--space-xl`), with nothing in between.
- Radii are `--radius-sm` for controls, `--radius-md` for cards and `--radius-lg` for panels.
- Product screens use one shadow for popovers (`--shadow-pop`). Cards sit on rules, not shadows.

**Motion.**
- One easing for things that arrive (`--ease-out`), one for things that leave (`--ease-in`). Durations are
  `--dur-short` and `--dur-med`.
- Animate transform and opacity only.
- Spinners turn once every 1.4 s: a quarter arc on a faint ring, small. A spinner never starts over while it shows:
  nothing re-renders the control it's on (a live update waits until the post is back).
- Motion explains a change (something moved, arrived or finished). It never only decorates.
- `prefers-reduced-motion` turns spatial motion into a short crossfade.

## Components

One of each. A new variant needs a reason in its commit, and an entry here.

| Component | Use | Rules |
|---|---|---|
| Primary button (`.btn-primary`) | The screen's one main action | One per screen or panel. A verb plus its object ("Start session", "Apply to 6 sessions") |
| Button (`.btn`) | Other actions | Secondary actions beside the primary |
| Text link (or `.btn-ghost`) | Cancel, Learn how, secondary paths | Never two links that look like buttons. Cancel and Dismiss are never red |
| Danger button (`.btn-danger`) | Deleting or stopping something | Asks to confirm only when undo isn't possible; otherwise does it and offers Undo |
| Tab bar (`.tabbar`, sc-11572) | Switch between the pages of one sidebar entry | Under the entry's heading, the same on every page that has one: underlined selected tab, each tab its own address, scrolls sideways on a phone, arrow keys move. Never for in-page choices (that's the segmented control) |
| Segmented control (`.segmented`, web/segmented.css) | Pick one of up to about 6 options, including filters | Replaces radio rows and chip rows. A "Keep" or "All" choice is a segment, selected by default |
| Select (designed, sc-11008) | Pick one of more than 6 | The designed select, never a native `<select>`. Past about 15 options (sessions, people), `data-search` adds a search field to its list |
| Pill (`.pill-*`) | A state: ok, waiting, failed, rented, quiet | Rounded, soft background, sans. A state pill and the row's text never say the same thing |
| Tag (`.tag`) | A setting that differs from the default (model, window, mode) | Outline, sans, secondary ink. Only a non-default permission mode gets the accent-soft fill |
| Card | A group of related things | Rule border, `--radius-md`, no shadow on product screens |
| Code line (new) | A command to run | Mono, with a copy button. The only place mono sits on a first-run screen |

## Chat

One design for every place a person talks to an agent: the dashboard's session page, a page's chat, the Chrome side
panel and the phone apps (sc-12025). `design/chat/index.html` is the reference: every part below in every state, light
and dark, on a wide page, in the 400px panel and at phone width. `design/chat/chat.css` holds its tokens and parts.
It becomes `web/chat.css` (stage 2), which the web surfaces share. The phone apps take the same token names and
states (stage 3). A change to the chat starts in the reference. The look is the phone redesign's (sc-11571).

**Which part for what.**

| You need | Use | Not |
|---|---|---|
| The agent's words | Plain text at full width, Markdown, no bubble | A grey bubble |
| The person's words | A cobalt bubble on the right (`--color-accent-fill`, white text), tail at the bottom right | Accent-soft with ink text |
| Anything else that reaches the agent: another session, a team's agent, mail, a webhook | A quiet card on the left, "From **docs** on studio", with the agent's own marks ("Outside data", the team's name) | A bubble on the right; a bare address in mono |
| Who wrote a bubble | The person's name above it, only where more than one person writes to the session | "You" over every bubble |
| A run of tool calls | One grey line, "Ran 3 commands · 2m", chevron on the right, which opens into the commands in mono with each result | A card per call; the calls open by default |
| A failed call | "1 failed" in red on the line; the call's icon and output red inside | A red card |
| What it's doing now | The working line, last in the conversation: three squares, "Working · 12s" | A pulsing dot only in the header |
| Its turn ended | The done line: a green square, "Done 14:05" | Nothing |
| Something it needs your yes for | The approval card, at the end, amber rule: what it wants in a Space Grotesk headline, the command, its reason quoted, Approve (primary), Deny (link) | A red card; six labelled facts |
| A question | The question card: the question as the headline, a card per choice with a radio, "Recommended" on one, "Or say it in your own words", Send answer, Not now | Uppercase topic labels; choices as buttons |
| Answered | The card folds: what was asked, the answer in bold, the person's words quoted, "Answered from your phone · 14:06" | The full card kept, disabled |
| A message sent while it works | A dashed bubble, "Queued: it reads this when its turn ends", Edit, Don't send | A separate queue box |
| A message that hasn't arrived | The bubble, then why and what happens next ("Not delivered yet: server is offline. It goes once it's back."), Don't send | A silent bubble |
| Sending | The bubble at 70%, a spinner and "Sending…"; the send button turns into the spinner | A disabled button with nothing moving |
| Writing | The composer: one box with + on the left and the round send on the right, "Message billing-bugfix". Past one line the text takes the whole width and the buttons go on a row under it; it grows to 15rem, then scrolls | Buttons beside a multi-line draft, squeezing it into a column; a text "Send" button outside the field |
| Stopping it | While it works and the field is empty, the send button is Stop (a filled square) | A pause icon |
| Nothing can be sent from here | One line in place of the composer saying why, and the one thing to do (Resume, Sign in) | A greyed composer; the reason in the placeholder |
| What the session is (folder, model, ID, handoffs) | Details: a sheet attached flush under the header, its full width, the chat dimmed under it (tap the dim or Escape to close). Sessions by tab name ("planning on laptop"), a machine's shell as "a shell on laptop"; IDs only in its mono rows | A floating card with the chat showing round it; `-@laptop`; a raw session ID as a link |
| Back to the newest | "↓ Latest", centred just above the composer's top edge, rising with it as a draft grows | A button at a fixed offset that ends up over the draft |
| A notice from Fleetlayer (compacted, model changed) | One centred grey line with its time | A pill |
| The connection dropping | A bar under the header: "Reconnecting…" with a spinner; after 30 s, amber, "Can't reach your fleet. Trying again every few seconds." with Retry now | Silence; a dot in a sidebar the panel doesn't show |
| The agent's machine offline | A bar under the header: "server is offline. Messages go once it's back." | |
| Loading | The chat's own outline, at the bottom where the messages land, with the real header and composer | A spinner on a blank panel |
| Nothing said yet | One quiet centred line, "Nothing said yet.", and the composer ready | An empty card |
| It didn't load | "The chat didn't load", "server didn't answer.", Retry (primary), "Change dashboard" where the address could be wrong | A red box |

**Status: the logo's squares.** One agent is one square; its colour is its state. The same square, with the same word,
in the session list, on a machine's card, in a notification and in the chat's header. A glyph goes inside only where
colour alone can't say it.

| State | Square | Word |
|---|---|---|
| Working | cobalt | Working |
| Needs you | amber, a hand | Needs you |
| Finished, not yet looked at | green, a tick | Finished |
| Idle | grey | Idle |
| Starting | a cobalt outline | Starting… |
| Offline (its machine) | a faint outline | Offline |

The header: the square, the name in sans with "on server" in grey, then the status word first on the line under it
(then harness, model, when). On a phone the name is centred, with the machine and the word under it. The square
doesn't pulse: the working line is the one thing that moves.

**Type.** The conversation is Inter at `--chat-text` (16px; the phones use their body size). Headlines in a card (a
question, an approval, an error) are Space Grotesk at `--chat-headline`. Meta lines (status, tool steps, times,
marks) are `--chat-meta`. Mono only for commands, paths and output (`--chat-code`). No uppercase labels.

**Shape.** Bubbles `--chat-radius-bubble` with a `--chat-radius-tail` corner. Cards (questions, approvals, opened
steps) `--chat-radius-card`, on a hairline, never a shadow. The composer is a pill, `--chat-radius-field`. The
conversation is at most `--chat-measure` wide, with `--chat-side` margins (1rem in the panel and on a phone).

**Motion.** The spinner (a quarter arc, one turn every `--chat-spin`) and the working line (`--chat-working`) keep
moving with Reduce Motion on: they say something is live. Everything that slides crossfades instead.

**Tokens.** The chat uses `web/fleetlayer.css`'s names, with `--color-faint`, `--color-idle`, `--color-accent-line`,
`--color-on-warn` and the `--chat-*` sizes added. Values are in `design/chat/chat.css`. The phone apps use the same
names:

| Token | Is | Phone name today |
|---|---|---|
| `--color-paper` | the page | `background` |
| `--color-surface` | cards, the composer | `card`, `field` |
| `--color-surface-2` | code, opened steps, other sessions' cards | `code`, `fillTertiary`, `chatBar` |
| `--color-ink` / `-ink-2` / `-ink-3` / `--color-faint` | text, strongest to faintest | `label` / — / `secondary` / `tertiary` |
| `--color-rule` / `-rule-2` | hairlines; a control's edge | `separator` / — |
| `--color-accent` | links, selection, the working square | `accent` |
| `--color-accent-fill` + `--color-on-accent` | your bubble, the primary button, send | `accentFill` |
| `--color-accent-soft` / `--color-accent-line` | a picked choice; a quote's rule, a queued bubble | `accentWash` / — |
| `--color-warn` / `-warn-ink` / `-warn-soft` / `--color-on-warn` | what waits on you | `orange` / `warnInk` / `warnWash` / — |
| `--color-ok` / `-ok-soft` | finished | `green` / `okWash` |
| `--color-bad` / `-bad-soft` | failures only | `red` / — |
| `--color-idle` | an idle square | `idle`, `gray` |

**Words.** One string per state, the same on every surface, in the copy deck (`copy.toml`) when stage 2 builds it:
the status words above; "Ran 3 commands · 2m", "Thought · 8s", "1 failed"; "Working · 12s"; "Done 14:05"; "Wants to
run a command"; "It's waiting on a prompt in its terminal"; "Send answer", "Not now"; "Approve", "Deny"; "Queued: it
reads this when its turn ends", "Edit", "Don't send"; "Sending…"; "Not delivered yet: … It goes once it's back.";
"Not sent: …", "Retry", "Delete"; "Message {name}"; "This session has ended." + "Resume"; "Nothing said yet.";
"The chat didn't load"; "Reconnecting…".

## Limits

- Navigation: about 7 items at one level, no group headings. Anything else is a tab inside one of them, or appears once it's in use.
- The homepage: 5 or 6 sections, one primary call to action.
- Product screens: the overview fits one 1440x900 screen.
- Help: `fleetlayer --help` fits one 80x24 screen, in groups (Everyday, Your fleet, Admin).
- No uppercase eyebrow labels over headings, except where the content is truly ordinal (steps 1, 2, 3).

## First-run and empty states

- **A first screen is never empty when we can avoid it.** One computer and no sessions shows that computer, with
  "Start a session" on it, not a blank list.
- **An empty state is**, in this order:
  - a one-sentence headline saying what will appear here, in the reader's words ("Your sessions show up here");
  - at most one line saying how to fill it;
  - one primary action, or the one command to run, in a code line with a copy button.
  Nothing else: no feature list, at most one "Learn how" text link.
- **No illustrations or icons in circles.** Place the empty state in the top third of the content area, about 420px
  wide, with the headline at section-title size.
- **Loading is a skeleton of the real rows**, never a spinner over a blank panel.
- **An error says what happened and the one thing to do**, with Retry where retrying makes sense.
- **Nothing waiting is one quiet line** ("All caught up"), not an empty card.
- **Every state is in the VisualCI suites** next to the full demo, at 1440 and 390, light and dark.

## Feedback, honesty and trust

- **Feedback matches the wait.** Under about 100 ms, show nothing but the result. Up to a second, disable the control
  so it can't be pressed twice. Longer than that, add a spinner on the control itself and say what it's doing
  ("Starting…"). Past about ten seconds, show progress or what it's waiting for, and a way to stop.
- **Never claim more than happened.** "Sent" means the other side has it; until then it's "Sending…", and a failure is
  "Not sent", with the reason and Retry. A toast never says "Done" for something that was only queued.
- **Missing data shows how to get it.** A blank or "—" alone is a dead end: name the one action or command that fills
  it ("No readings yet: they arrive once a session has run").
- **One place for what needs you.** Questions, steps and approvals collect in one list per surface (the dashboard's
  Needs you, the phone's Needs you tab, the band in a terminal). No second feed, inbox or bell that holds the same
  things differently.
- **Every item that needs you has a box to write in.** A question, a step to do (`--done`), a yes or no, a choice,
  a prompt or a request: each one, on every surface, takes anything else the person wants to tell its agent, and
  sends it. It's how they redirect an agent (Nathan, 9 Dec 2026: without it the page "isn't going to work at all"). No
  asker can turn it off, and it's never folded behind a button. No "Can't do it" button either: the box says it.
  Send is a round arrow inside the box at its right edge, shown once there are words, as on the phone; never a
  separate Send button. Every item reads in one order: what's asked, then the box, then the decision (Done as the
  primary button with Dismiss quiet beside it; Deny and Approve under the box), so writing comes before deciding.
- **One status language in every list.** Working, waiting on you, done and failed look the same in the dashboard, the
  phone and the session manager's tabs: the same state colour, the same glyph, the same word.
- **What someone typed survives.** A draft outlives a restart, a sign-in that lapsed and a lost connection, and comes
  back where it was written.
- **A refresh never moves your place.** Coming back to a page (focus, a tab switch, a live update, a re-render) keeps
  the item that's open, the scroll position and what's typed. The address is the source of truth (`?item=` on Needs
  you). When the open item goes (answered elsewhere), the next one below it opens, never the first (Nathan, 9 Dec 2026:
  "absolutely never ever let that happen"). `scripts/screenshots/needs-you-place.mjs` checks it in CI.
- **A click is instant.** A list you work through (Needs you) loads every item's content with the page, so choosing
  a row, a filter or the next item shows it without a request, and the live stream keeps the list current (Nathan, 9
  Dec 2026: clicking was "incredibly slow and annoying"). Sending still waits to be taken (below).
- **A list beside its item scrolls on its own.** On a wide screen the page stays still and the list and the open item
  each scroll inside the window; the wheel moves the one under the pointer, and the chosen row is scrolled to only
  when it's out of view (Nathan, 9 Dec 2026: a long card moved only once the list reached its end; after Send the list
  went back to the top). On a phone, one at a time.
- **Answering moves you on.** Once an item is answered (an answer, Done, Approve, Deny, or words sent to its agent),
  the button shows a calm spinner until the answer is taken, so you know it went through; then the next one opens, its box ready to type in: the one below it in the list as filtered, else the one
  above, never a blank pane and never back to the first. With nothing left, the list's "All caught up". The address
  follows (`?item=`), and Cmd+Enter does the same as the button (Nathan, 9 Dec 2026). A refused answer stays on its
  item, says why and keeps the words, with Send ready again. Never moved on before it's taken.
- **Trust prompts have one look that only Fleetlayer draws.** Approvals, pairing ("Connect to laptop?") and grants
  show exactly what's being allowed (the command, the machine, the key fingerprint), in Fleetlayer's own words. Text
  from the requester appears inside them only as marked outside data, never as the prompt's title or buttons.
- **Ask for a permission after showing why.** Before the system's notification prompt, show what a notification
  will look like and what it's for, so the answer is informed.

Credit: the first four rules and the pairing preview adapt Orca's UX rules (stablyai/orca, `docs/STYLEGUIDE.md` and
`docs/styleguide/ux-rules.md`, MIT), in our words. Taken from them on purpose, and left out:
- **The in-app star prompt** that stars the repo with the person's own GitHub sign-in, and repeats after dismissal.
  A star Fleetlayer asks for is one modest line after a real success, shown once, opening GitHub (sc-11090).
- **Bypass mode and telemetry on by default.** Approvals stay on and nothing goes to a vendor (AGENTS.md).
- **Separate styles per plugin tier.** Fleetlayer's add-ons are processes with no UI of their own, so there's
  nothing to restyle; the trust-prompt rule above covers the part that matters.

## Marketing pages: crafted, not decorated

fleetlayer.ai sells, and has one owner (below). It can carry more craft than product screens: a designed background,
layered panels, gradients and motion. Each has to serve the page's one promise.

- **One promise in the hero**, in the reader's words, with the product working beside it or under it. The picture is
  real demo screens composed with care (cropped, layered and lit), never a cartoon.
- **Backgrounds and gradients come from tokens:** low-chroma washes of the accent and paper, one light source per
  page, no rainbow meshes and no glow behind every card.
- **Panels are built in layers:** a surface, a hairline border and at most one soft shadow, with a consistent radius.
- **Motion shows a flow** (a question arriving on a phone, an approval going back), plays once, and respects
  reduced motion.
- **Sections don't repeat a layout.** Each section has one idea, and the page ends with the one call to action again.
- **Honest copy:** real numbers or none. Testimonials and logos only when they're real and permitted.

## Surfaces

- **Web.** These tokens and components, checked by `fleetlayer_web::check_page` and VisualCI.
- **iPhone.** Native iOS controls and type, with the same words, the same states and the same accent.
- **Android.** Material, designed for Android rather than ported from iOS, with the same words and states.
- **CLI.** Help is grouped, one line per command. Output names things the way the screens do, and colour
  follows the state colours.
- **System strings.** Session titles, approvals, refusals and status lines are written once in the copy deck and
  used by every surface.

## The checklist

Run it before calling a screen done, and say in the commit that you did:

1. One idea: the screen's purpose fits in one sentence, and that sentence is its headline.
2. One primary action, and it's obvious.
3. The first-run states (empty, one item, loading, error) are designed and in VisualCI, and feedback matches the
   wait without claiming more than happened.
4. The words are the reader's: nothing from the "Not" column on a screen a new person sees.
5. One string on every surface.
6. Counted: steps, fields, waits and new words are in the commit, and none grew.
7. Subtracted: the commit says what was removed.
8. Within the limits above. Mono only for code, one pill style, one easing.
9. The real product is the picture.
10. Checked at 390 and 1440, light and dark: every screenshot looked at.
11. Held next to a reference (the same kind of screen from a product that does it well) and the difference written down.
12. Reviewed by the design reviewer before it's called done.

## Review and ownership

- **The design reviewer** reviews each change to a screen, the homepage, the first run or the apps before it's
  called done. That reviewer is a standing session on the maintainer's fleet. Send it the commit and the VisualCI
  build. It answers with an approval or a punch list.
- **The homepage has one owner**, the same reviewer. A new feature updates its docs page and the Features page, and
  never adds a homepage section. A change that alters a claim the homepage makes goes to the owner.
- **Design skills:**
  - Hallmark in audit mode for an existing screen, which reads this file first.
  - `copywriting` for new words, `copy-editing` for existing ones.
  - `minimalist-ui` and `redesign-existing-projects` for product screens.
  - `design-taste-frontend` for marketing pages.
  - Treat font bans in any skill as overruled by the type above.
