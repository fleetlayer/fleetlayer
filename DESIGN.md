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
- **The state colours mean state, never decoration.** They are ok (green), warn (amber, for "waiting on you"), bad
  (red, only for failures and destructive actions), off (grey) and rented (purple).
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
- Spinners turn once every 1.1 s.
- Motion explains a change (something moved, arrived or finished). It never only decorates.
- `prefers-reduced-motion` turns spatial motion into a short crossfade.

## Components

One of each. A new variant needs a reason in its commit, and an entry here.

| Component | Use | Rules |
|---|---|---|
| Primary button (`.btn-primary`) | The screen's one main action | One per screen or panel. A verb plus its object ("Start session", "Apply to 6 sessions") |
| Button (`.btn`) | Other actions | Secondary actions beside the primary |
| Text link (or `.btn-ghost`) | Cancel, Learn how, secondary paths | Never two links that look like buttons |
| Danger button (`.btn-danger`) | Deleting or stopping something | Asks to confirm only when undo isn't possible; otherwise does it and offers Undo |
| Segmented control (`.segmented`, new) | Pick one of up to about 6 options, including filters | Replaces radio rows and chip rows. A "Keep" or "All" choice is a segment, selected by default |
| Select (designed, sc-11008) | Pick one of more than 6 | The designed select, never a native `<select>` |
| Pill (`.pill-*`) | A state: ok, waiting, failed, rented, quiet | Rounded, soft background, sans. A state pill and the row's text never say the same thing |
| Tag (`.tag`) | A setting that differs from the default (model, window, mode) | Outline, sans, secondary ink. Only a non-default permission mode gets the accent-soft fill |
| Card | A group of related things | Rule border, `--radius-md`, no shadow on product screens |
| Code line (new) | A command to run | Mono, with a copy button. The only place mono sits on a first-run screen |

## Limits

- Navigation: about 7 items at one level. Anything else goes under Settings, or appears once it's in use.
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
- **Nothing waiting is one quiet line** ("Nothing waiting for you"), not an empty card.
- **Every state is in the VisualCI suites** next to the full demo, at 1440 and 390, light and dark.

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
3. The first-run states (empty, one item, loading, error) are designed and in VisualCI.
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
