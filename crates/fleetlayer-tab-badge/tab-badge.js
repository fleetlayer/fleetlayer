// Copyright 2026 Nathan Broadbent. Licensed under the Apache License, Version 2.0.
// First written for Quietdeck (web/src/components/TabBadge.tsx), moved here so Quietdeck and Fleetlayer share it.

/** A count on a browser tab's icon and in its title, as Gmail draws its unread count: a white badge with black figures
 * across the icon's lower half, centred on the figures' ink to the pixel. No framework, no dependencies. */

const SIZE = 64;
/** Gmail's tab badge: white, with black figures. */
const BADGE_FILL = "#ffffff";
const BADGE_TEXT = "#000000";

/** What the badge says: the count, or "99+" past 99. */
export function badgeLabel(count) {
  return count > 99 ? "99+" : String(count);
}

/** The title with the count in front ("(3) Inbox"), or the title alone at zero. */
export function badgedTitle(title, count) {
  return count > 0 ? `(${badgeLabel(count)}) ${title}` : title;
}

const icons = new Map();
function loadIcon(src) {
  let p = icons.get(src);
  if (!p) {
    p = new Promise((resolve, reject) => {
      const img = new Image();
      img.onload = () => resolve(img);
      img.onerror = reject;
      img.src = src;
    });
    p.catch(() => icons.delete(src));
    icons.set(src, p);
  }
  return p;
}

/** `label` in black on a transparent canvas, and where its ink starts and ends, in fractional pixels: an edge row
 * counts for as much of a row as it's covered. Chrome snaps text to whole pixels, so the caller places this canvas
 * at the exact offset that centres the ink. */
function inkedLabel(label, font) {
  const canvas = document.createElement("canvas");
  canvas.width = SIZE;
  canvas.height = SIZE;
  const ctx = canvas.getContext("2d");
  if (!ctx) return null;
  ctx.font = font;
  ctx.fillStyle = BADGE_TEXT;
  ctx.textAlign = "center";
  ctx.textBaseline = "middle";
  ctx.fillText(label, SIZE / 2, SIZE / 2);
  const data = ctx.getImageData(0, 0, SIZE, SIZE).data;
  const cover = [];
  for (let row = 0; row < SIZE; row++) {
    let most = 0;
    for (let col = 0; col < SIZE; col++) most = Math.max(most, data[(row * SIZE + col) * 4 + 3]);
    cover.push(most / 255);
  }
  const first = cover.findIndex((c) => c > 0);
  if (first < 0) return null;
  const last = cover.length - 1 - [...cover].reverse().findIndex((c) => c > 0);
  return { canvas, top: first + 1 - cover[first], bottom: last + cover[last] };
}

/** The icon at `src` with `label` in a white badge across its lower half, as a PNG data URL: as tall as Gmail's,
 * with figures about two thirds of its height, centred on their ink, and as wide as the figures need (two or three
 * fill the icon). `fontFamily` is a CSS font-family list for the figures, at weight 500. */
export async function badgedIcon(src, label, fontFamily) {
  const img = await loadIcon(src);
  const canvas = document.createElement("canvas");
  canvas.width = SIZE;
  canvas.height = SIZE;
  const ctx = canvas.getContext("2d");
  if (!ctx) return src;
  ctx.drawImage(img, 0, 0, SIZE, SIZE);
  const h = 36;
  let size = 34;
  const font = () => `500 ${size}px ${fontFamily}`;
  ctx.font = font();
  while (size > 20 && ctx.measureText(label).width > SIZE - 4) {
    size -= 1;
    ctx.font = font();
  }
  const w = Math.min(SIZE, Math.max(h, ctx.measureText(label).width + 8));
  const x = SIZE - w;
  const y = SIZE - h;
  ctx.beginPath();
  ctx.roundRect(x, y, w, h, 9);
  ctx.fillStyle = BADGE_FILL;
  ctx.fill();
  // Centred on the figures' drawn ink, so the space above them matches the space below.
  const ink = inkedLabel(label, ctx.font);
  if (ink) ctx.drawImage(ink.canvas, x + w / 2 - SIZE / 2, y + h / 2 - (ink.top + ink.bottom) / 2);
  return canvas.toDataURL("image/png");
}

function setIcon(href, type) {
  let link = document.querySelector('link[rel="icon"]');
  if (!link) {
    link = document.createElement("link");
    link.rel = "icon";
    document.head.appendChild(link);
  }
  link.type = href.startsWith("data:") ? "image/png" : type;
  link.href = href;
}

/** The installed app's icon badge (the Badging API), where the browser has one. */
function setAppBadge(count) {
  if (!("setAppBadge" in navigator)) return;
  const done = count > 0 ? navigator.setAppBadge(count) : navigator.clearAppBadge();
  // Refused without notification permission on some browsers: the tab's own icon still shows the count.
  done.catch(() => undefined);
}

let shown = 0;

/** Shows `count` on the tab: on its icon (the base icon at zero), in front of `title` when one is given, and on the
 * installed app's icon when `appBadge` is set. A later call wins over one still drawing. */
export function setTabBadge(count, { icon, iconType = "image/svg+xml", title, font = "sans-serif", appBadge = false }) {
  const n = count > 0 ? Math.floor(count) : 0;
  const call = ++shown;
  if (appBadge) setAppBadge(n);
  if (title !== undefined) document.title = badgedTitle(title, n);
  if (n === 0) {
    setIcon(icon, iconType);
    return Promise.resolve();
  }
  return document.fonts.ready
    .then(() => badgedIcon(icon, badgeLabel(n), font))
    .then((href) => call === shown && setIcon(href, iconType))
    .catch(() => call === shown && setIcon(icon, iconType))
    .then(() => undefined);
}
