# @fleetlayer/tab-badge

A count on a browser tab's icon and in its title, as Gmail shows unread mail: a white badge with black figures across
the icon's lower half, centred on the figures' ink to the pixel, "99+" past 99, gone at zero. Plain JavaScript (an ES
module), no framework and no dependencies. Fleetlayer's dashboard and Quietdeck use it. Apache License 2.0.

```js
import { setTabBadge } from "@fleetlayer/tab-badge";

setTabBadge(3, { icon: "/icon.svg", title: "Inbox", font: '"Inter Variable", sans-serif' });
// The tab's title is "(3) Inbox", and its icon is /icon.svg with a 3 on it. At 0, both go back.
```

Options: `icon` (the tab's own icon, same origin), `iconType` (its type, default `image/svg+xml`), `title` (the
title without a count; left alone when not given), `font` (a CSS font-family list for the figures, at weight 500;
load the font on the page first) and `appBadge` (also set the installed app's badge, where the browser has the
Badging API). A later call wins over one still drawing. `badgedIcon(src, label, font)` returns the drawn icon as a PNG
data URL, and `badgeLabel` and `badgedTitle` the words.

A page with a Content Security Policy needs `img-src data:` for the badged icon. An SVG icon needs `width` and
`height` on its root, or some browsers can't draw it on a canvas.

## Installing it

- **From a Rust web service:** depend on the `fleetlayer-tab-badge` crate and serve `fleetlayer_tab_badge::JS` as
  `text/javascript` at a path of your own; import it from there (`import("/assets/tab-badge.js")` works from a
  classic script too).
- **From a JavaScript app:** with pnpm, as a git dependency on this folder, pinned to a commit:
  `"@fleetlayer/tab-badge": "github:fleetlayer/fleetlayer#<commit>&path:crates/fleetlayer-tab-badge"`.

Tests: `node --test crates/fleetlayer-tab-badge/` (the words), and the dashboard's screenshots draw the icon.
