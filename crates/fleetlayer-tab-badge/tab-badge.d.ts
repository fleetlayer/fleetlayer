// Copyright 2026 Nathan Broadbent. Licensed under the Apache License, Version 2.0.

export interface TabBadgeOptions {
  /** The tab's own icon, shown at zero and drawn under the badge (same origin, so the canvas can read it). */
  icon: string;
  /** The icon's type, for the `<link rel="icon">` at zero. Default `image/svg+xml`. */
  iconType?: string;
  /** The title without a count: shown as "(3) <title>", or as is at zero. Left alone when not given. */
  title?: string;
  /** A CSS font-family list for the figures, drawn at weight 500. Default `sans-serif`. */
  font?: string;
  /** Also set the installed app's icon badge (the Badging API), where the browser has one. */
  appBadge?: boolean;
}

/** What the badge says: the count, or "99+" past 99. */
export function badgeLabel(count: number): string;
/** The title with the count in front ("(3) Inbox"), or the title alone at zero. */
export function badgedTitle(title: string, count: number): string;
/** The icon at `src` with `label` in a white badge across its lower half, as a PNG data URL. */
export function badgedIcon(src: string, label: string, fontFamily: string): Promise<string>;
/** Shows `count` on the tab's icon (nothing at zero), and in its title when `title` is given. */
export function setTabBadge(count: number, options: TabBadgeOptions): Promise<void>;
