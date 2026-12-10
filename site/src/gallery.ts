// The screenshots on /screenshots/, from VisualCI's public gallery of this repo's project (visualci.yml, `gallery:`):
// the approved shots on main, each at a stable URL that updates when a change is approved. visualci-astro-gallery reads
// the manifest at build time and fails the build when it can't, so the page never ships without its screenshots.
// https://visualci.com/docs/gallery/
//
// A shot's name says how it pairs: `<screen>-<light|dark>[-<width>]`, under a group's folder (`ios/`, `mac/`) or at the
// top (the dashboard's, from scripts/screenshots/take.mjs, the pages site's, `pages-…`, from pages.mjs, the AI auth
// hub's, `hub-…`, from hub.mjs, the status page's, `status-…`, from status.mjs, and sign-in's, `signin-…`, from
// signin.mjs). Light and dark, desktop and phone, are separate shots. A screen missing one of them (one theme approved,
// the other still waiting for review) is left off the page rather than failing the whole site's build: `complete`
// below drops it, and the Site run warns and lists it (sc-12001).

import { readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { parse } from "yaml";
import { buildModel, parseShot, type LoadOptions } from "visualci-gallery/render";

export const MANIFEST = "https://app.visualci.com/g/docspring/fleetlayer.json";

/** A shot's bare URL in the gallery (`overview-light-1440`): the latest approved version on main, under one address. */
export function bareShot(shot: string): string {
  return `https://app.visualci.com/g/docspring/fleetlayer/${shot}.png`;
}

/** Each published shot's URL as the manifest gives it: with `?v=`, which changes with every approved version, so a
 *  browser or CDN never serves a cached older screen under the same address. */
export function shotUrls(manifest: Manifest): Map<string, string> {
  const urls = new Map<string, string>();
  for (const g of manifest.groups) for (const item of g.items) urls.set(item.name, item.url);
  return urls;
}

/**
 * The URL the site links for a shot. With the manifest (`urls`), the shot must be one it publishes: a shot visualci.yml's
 * `gallery:` leaves out answers 404, so the build fails naming it. Without the manifest (VisualCI didn't answer), the
 * bare URL, so the homepage still builds.
 */
export function shotUrl(urls: Map<string, string> | null, shot: string): string {
  if (!urls) return bareShot(shot);
  const url = urls.get(shot);
  if (!url) {
    throw new Error(`The site links the screenshot "${shot}", which VisualCI's gallery doesn't publish (it would answer 404): add it to a group in visualci.yml's gallery:, or link a published one`);
  }
  return url;
}

// The published screens: each shot's title and sentence are visualci.yml's (`gallery.entries`), which VisualCI also puts
// in the manifest, read here from the same checkout so a pull request's site shows its own wording. The screenshots
// CI takes and the ones published to show the product off are different things (Nathan, 10 Dec 2026): visualci.yml's
// `strict` fails a build that publishes a shot with no entry, and a screen with none is left off the page
// (`complete`), so none ever shows its snapshot name. The page shows them in visualci.yml's order.
type Entry = { title: string; description?: string };
const entries: Record<string, Entry> =
  parse(readFileSync(resolve(process.cwd(), "../visualci.yml"), "utf8")).gallery?.entries ?? {};

/** Each screen's title and caption, from its shots' entries (every shot of a screen has the same), in their order. */
export const KNOWN: Record<string, { title: string; caption: string | null }> = {};
for (const [name, entry] of Object.entries(entries)) {
  KNOWN[parseShot(name).key] ??= { title: entry.title, caption: entry.description ?? null };
}

// The groups in the order the page shows them; a group VisualCI adds later comes after these.
const GROUPS = ["Web", "Architecture", "iPhone", "Android", "Mac approver", "Pages", "AI Auth Hub", "SSO Sign-in", "Status page"];

/** `<title>` of each group's page, /screenshots/<group>/ (the tab, switched in place, sets the same). */
const page = (title: string) => `${title} | Fleetlayer`;

/** Each group's page (path mode, `tabPaths`): its title and meta description. */
const PAGES: Record<string, { pageTitle: string; description: string }> = {
  Web: {
    pageTitle: page("Fleetlayer's dashboard"),
    description: "Your fleet, its sessions and everything waiting on you, in a browser.",
  },
  Architecture: {
    pageTitle: page("Your fleet's architecture"),
    description: "Your machines, services, trust zones and secrets, drawn live from your fleet.",
  },
  iPhone: {
    pageTitle: page("Fleetlayer for iPhone"),
    description: "Answer your agents, approve with Face ID and follow every session from your phone.",
  },
  Android: {
    pageTitle: page("Fleetlayer for Android"),
    description: "Answer your agents, approve with your fingerprint and follow every session from your phone.",
  },
  "Mac approver": {
    pageTitle: page("Fleetlayer Approve for the Mac"),
    description: "Allow what an agent asks for with Touch ID, in a window of its own.",
  },
  Pages: {
    pageTitle: page("Pages your agents write"),
    description: "Screenshots, results and the decisions they need from you, with a chat beside each and every version kept.",
  },
  "AI Auth Hub": {
    pageTitle: page("The AI auth hub"),
    description: "Every Claude and Codex account's sign-in and usage, shared with every machine.",
  },
  "SSO Sign-in": {
    pageTitle: page("One sign-in for everything"),
    description: "One passkey signs you in to every service your fleet runs, and your company's sign-in works too.",
  },
  "Status page": {
    pageTitle: page("Your laptop's status page"),
    description: "Every service on your laptop, whether it answers, and who hears when one stops.",
  },
};

/** The gallery component's options: titles, captions and order for the screens we know (anything new comes after
 * them, under its own name), the groups' order and pages, and Fleetlayer Approve's Mac windows, which have no width in
 * their names: desktop-sized, shown whole and centred in their cards rather than cropped. Each group has a page of its
 * own, /screenshots/<group>/, and the tabs are links between them (pages/screenshots/[group].astro). */
export const gallery: LoadOptions = {
  manifest: MANIFEST,
  // The manifest, less the screens it can't show whole (see `complete`).
  fetch: (url, init) => completeFetch(url, init),
  title: null,
  screens: KNOWN,
  order: Object.keys(KNOWN),
  groupOrder: GROUPS,
  groups: { ...PAGES, "Mac approver": { ...PAGES["Mac approver"], size: "desktop", fit: "contain" } },
  tabPaths: "/screenshots",
  // The "Screenshots by VisualCI" line under the gallery (off by default since visualci-gallery 0.3.0).
  credit: true,
  // A "New" badge on recently changed screens: off on our own galleries (Nathan, sc-9560).
  newBadges: false,
};

/** The gallery's shape of a manifest: groups of named shots. */
type Manifest = Parameters<typeof buildModel>[0];

/** Where the build lists the screens it left out, for the Site run's last step to report (site.yml). */
export const SKIPPED_FILE = "gallery-skipped.txt";

/**
 * `manifest` without the screens the gallery can't show whole, and a line for each one left out: a screen whose dark
 * shot is approved and whose light one is still waiting for review, say. The gallery's own rules decide what's
 * missing: each refusal names one screen, which is dropped from its group before trying again. Any other refusal (a
 * manifest that isn't one, nothing to show) still fails the build.
 */
export function complete(manifest: Manifest, options: LoadOptions = gallery): { manifest: Manifest; skipped: string[] } {
  const skipped: string[] = [];
  let m: Manifest = structuredClone(manifest);
  // Every screen shown has its own title and sentence: one without (a suite whose newest build on main still
  // publishes an older gallery list) is left out and named, never shown under its snapshot name. visualci.yml's
  // `strict` fails a build that publishes one, and the site's tests check its groups against its entries.
  const known = options.screens ?? {};
  m = {
    ...m,
    groups: m.groups.map((g) => ({
      ...g,
      items: g.items.filter((item) => {
        const key = parseShot(item.name).key;
        if (known[key]) return true;
        const line = `${g.name}: ${key} (no title and caption)`;
        if (!skipped.includes(line)) skipped.push(line);
        return false;
      }),
    })),
  };
  m = { ...m, groups: m.groups.filter((g) => g.items.length > 0) };
  for (;;) {
    try {
      buildModel(m, options);
      return { manifest: m, skipped };
    } catch (e) {
      const why = e instanceof Error ? e.message : String(e);
      const hit = /^gallery screen (.+) in group (.+) has no (.+) screenshot$/.exec(why);
      if (!hit) throw e;
      const [, screen, group, what] = hit;
      const before = m.groups.find((g) => g.name === group)?.items.length;
      m = {
        ...m,
        groups: m.groups.map((g) =>
          g.name !== group ? g : { ...g, items: g.items.filter((item) => parseShot(item.name).key !== screen) },
        ),
      };
      // A refusal that dropping can't fix would loop forever: let it fail the build.
      if (m.groups.find((g) => g.name === group)?.items.length === before) throw e;
      skipped.push(`${group}: ${screen} (no ${what} screenshot)`);
    }
  }
}

/** The completed manifest, fetched once per build: every group's page renders the same gallery. */
let completed: Promise<Manifest | Response> | undefined;

/** Fetches the manifest (once) and answers with `complete`'s, after warning about each screen left out. */
async function completeFetch(url: Parameters<typeof fetch>[0], init?: Parameters<typeof fetch>[1]): Promise<Response> {
  completed ??= (async () => {
    const res = await fetch(url, init);
    if (!res.ok) return res;
    const { manifest, skipped } = complete((await res.json()) as Manifest);
    for (const line of skipped) console.warn(`The screenshots page leaves out ${line}.`);
    writeFileSync(SKIPPED_FILE, skipped.map((line) => `${line}\n`).join(""));
    return manifest;
  })().catch((e: unknown) => {
    completed = undefined;
    throw e;
  });
  const got = await completed;
  if (got instanceof Response) {
    // A failed read isn't kept (nor a fetch that threw): the gallery's own retries (load's `attempts`) fetch again.
    completed = undefined;
    return got;
  }
  return new Response(JSON.stringify(got), { status: 200, headers: { "content-type": "application/json" } });
}
