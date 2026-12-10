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

import { writeFileSync } from "node:fs";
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

// The published screens (visualci.yml's gallery names each one): a title in the reader's words and one sentence on
// what they do there, in the order the page shows them. The screenshots CI takes and the ones published to show the
// product off are different things (Nathan, 10 Dec 2026): a screen without an entry here is left off the page
// (`complete`), and the site's tests fail when visualci.yml publishes one, so none ever shows its snapshot name.
export const KNOWN: Record<string, [string, string]> = {
  // The dashboard.
  overview: ["Your whole fleet at a glance", "What needs you, every machine with its sessions, and what just happened."],
  "needs-you": ["Everything waiting on you", "Answer your agents' questions and approvals from one list."],
  sessions: ["Every session on every machine", "See which agents need you, which are working and which are done."],
  session: ["Talk to any agent", "Read an agent's conversation as it happens, and write to it from your browser."],
  machines: ["Your machines", "Each machine's version, plugins and shared tools, and anything that needs fixing."],
  events: ["CI, alerts and mail, delivered", "Every event that came in, and the agent it reached."],
  access: ["Approve what agents ask for", "Decide your agents' requests, and see which admin windows are open."],
  usage: ["What's left on each subscription", "How fast your agents use each account, and when it runs out."],
  capacity: ["Room on every machine", "How busy each machine is, and who's waiting for a shared build server."],
  architecture: ["How your fleet fits together", "A live diagram of your machines, services and the webhooks they receive."],
  // The Architecture page's layouts, each as its export draws it.
  "architecture/cloud": ["Where everything runs", "Your machines and services in nested boxes, like a cloud provider's diagram."],
  "architecture/zones": ["Trust zones, ready for an audit", "Numbered flows between trust zones, with a table of each one."],
  "architecture/radial": ["Your fleet around its control plane", "The control plane in the middle, machines and outside services around it."],
  "architecture/access": ["Who can reach what", "Every role against everything it could use, as your policy decides."],
  "architecture/secrets": ["Where every secret goes", "Where each secret is kept, and the machines it reaches, sealed to each."],
  // The iPhone app.
  "ios/sessions": ["Every session in your pocket", "See who needs you, what's working and what's finished, on every machine."],
  "ios/conversation": ["Talk to an agent from your phone", "Follow what it's doing as it happens, and answer it."],
  "ios/needs-you": ["Answer your agents anywhere", "Questions and approvals from every agent, in one list on your phone."],
  "ios/approval": ["Approve with Face ID", "See exactly what an agent wants to do, then allow it with a glance."],
  "ios/usage": ["Subscriptions at a glance", "How much of each account is left, and when it runs dry."],
  "ios/machines": ["Your machines, on your phone", "Each machine in your fleet and the sessions it runs."],
  // The Android app.
  "android/sessions": ["Every session in your pocket", "See who needs you, what's working and what's finished, on every machine."],
  "android/conversation": ["Talk to an agent from your phone", "Follow what it's doing as it happens, and answer it."],
  "android/needs-you": ["Answer your agents anywhere", "Questions and approvals from every agent, in one list on your phone."],
  "android/approval": ["Approve with your fingerprint", "See exactly what an agent wants to do, then allow it with a touch."],
  "android/usage": ["Subscriptions at a glance", "How much of each account is left, and when it runs dry."],
  // Fleetlayer Approve for the Mac.
  "mac/approval": ["Approve with Touch ID", "A secret an agent asks for, the command it runs and why, in a window of its own."],
  "mac/proposal": ["Review a change to the rules", "An agent proposes new instructions: read its reason, then the change."],
  // Pages.
  "pages-page": ["Pages your agents write for you", "Screenshots, results and the decisions they need from you, on one page."],
  "pages-chat": ["Ask about a page, beside it", "Talk to the page's agent, quoting the part you mean."],
  "pages-edit": ["Edit with a live preview", "Change a page's words and see the result as you type."],
  "pages-history": ["Every version, kept", "Who changed a page, what changed, and a way back."],
  // The AI auth hub, sign-in and the status page.
  "hub-accounts": ["All your AI accounts in one place", "Each Claude and Codex account's sign-in and usage, shared with every machine."],
  "signin-login": ["One passkey for everything", "Sign in to every service your fleet runs with a single passkey."],
  "signin-passkeys": ["Your passkeys", "Each passkey, when it was added and last used, and adding another."],
  "signin-stepup": ["Confirm what matters", "Something only you may allow asks for your passkey, even when you're signed in."],
  "status-page": ["What's running on your laptop", "Every service, whether it answers, and who hears when one stops."],
};
// The groups in the order the page shows them; a group VisualCI adds later comes after these.
const GROUPS = ["Web", "Architecture", "iPhone", "Android", "Mac approver", "Pages", "AI Auth Hub", "SSO Sign-in", "Status page"];

/** The gallery component's options: titles, captions and order for the screens we know (anything new comes after
 * them, under its own name), the groups' order, and Fleetlayer Approve's Mac windows, which have no width in their
 * names: desktop-sized, shown whole and centred in their cards rather than cropped. */
export const gallery: LoadOptions = {
  manifest: MANIFEST,
  // The manifest, less the screens it can't show whole (see `complete`).
  fetch: (url, init) => completeFetch(url, init),
  title: null,
  screens: Object.fromEntries(Object.entries(KNOWN).map(([key, [title, caption]]) => [key, { title, caption }])),
  order: Object.keys(KNOWN),
  groupOrder: GROUPS,
  groups: { "Mac approver": { size: "desktop", fit: "contain" } },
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
  // publishes an older gallery list) is left out and named, never shown under its snapshot name. visualci.yml's list
  // is checked against KNOWN by the site's tests, so CI fails before one is published.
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

/** Fetches the manifest and answers with `complete`'s, after warning about each screen left out. */
async function completeFetch(url: Parameters<typeof fetch>[0], init?: Parameters<typeof fetch>[1]): Promise<Response> {
  const res = await fetch(url, init);
  if (!res.ok) return res;
  const { manifest, skipped } = complete((await res.json()) as Manifest);
  for (const line of skipped) console.warn(`The screenshots page leaves out ${line}.`);
  writeFileSync(SKIPPED_FILE, skipped.map((line) => `${line}\n`).join(""));
  return new Response(JSON.stringify(manifest), { status: 200, headers: { "content-type": "application/json" } });
}
