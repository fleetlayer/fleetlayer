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

/** A shot's stable URL in the gallery (`overview-light-1440`): it shows the latest approved version on main. */
export function visualci(shot: string): string {
  return `https://app.visualci.com/g/docspring/fleetlayer/${shot}.png`;
}

// Titles, captions and order for the screens we know; anything new comes after them, under its own name.
const KNOWN: Record<string, [string, string]> = {
  overview: ["Overview", "What needs you, every machine with its sessions, and the newest events."],
  "needs-you": ["Needs you", "Every question, approval and task your agents are waiting on, in one list, answered beside it."],
  sessions: ["Sessions", "Every running session: waiting on you, working, idle or done, with its latest summary."],
  session: ["A session", "One agent's conversation, live: read what it's doing and write to it."],
  machines: ["Machines", "Each machine and its nodes: versions, plugins, problems and the tools it shares."],
  events: ["Events", "Webhooks, CI results and schedules, and which sessions each one reached."],
  access: ["Access", "Requests waiting for your approval, and the admin windows that are open."],
  capacity: ["Capacity", "How much room each machine has, and the queues for shared build servers."],
  usage: ["Usage", "How fast your agents use each subscription, and when it runs out."],
  architecture: ["Architecture", "How the fleet is connected: machines, nodes, the webhooks it receives and how each is protected."],
  // The Architecture page's layouts, each as its export draws it (architecture/…).
  "architecture/cloud": ["Cloud", "Nested boxes by where things run, like a cloud provider's diagram."],
  "architecture/columns": ["Columns", "Left to right in the order a webhook delivery travels."],
  "architecture/zones": ["Zones", "Trust zones with numbered flows and a table of them, for an audit report."],
  "architecture/radial": ["Radial", "The control plane in the middle, machines and outside services around it."],
  "architecture/access": ["Access", "Who may use what: every role against everything it could reach, as the policy decides."],
  "architecture/secrets": ["Secrets", "Where each secret is kept, the node that sends it, and the nodes it reaches, sealed to each."],
  "architecture/network": ["Network", "What each machine runs on, the networks it's on, and the ports it opens on each."],
  "pages-page": ["A page", "What an agent wrote for you: screenshots, results and what it needs you to decide."],
  "pages-chat": ["Chat on a page", "Talk to the page's agent beside what it wrote, quoting the part you mean."],
  "pages-phone/iphone/page": ["A page on a phone", "What an agent wrote for you, read anywhere."],
  "pages-phone/iphone/chat": ["Chat on a phone", "The page's agent, a tap away from what it wrote."],
  "pages-edit": ["Editing a page", "The page's Markdown beside a live preview; on a phone, Source and Preview."],
  "pages-edit-preview": ["The preview", "On a phone, what the page will look like before you save."],
  "pages-edit-changed": ["A change while you edit", "The page's agent changed it while you edit: see the change and merge it."],
  "pages-history": ["History", "Every version of the page, who made it and what changed."],
  "pages-version": ["A version", "What changed in one version, and Restore to go back to it."],
  // The AI auth hub's (hub-…), from scripts/screenshots/hub.mjs.
  "hub-login": ["Signing in", "Sign in with Fleetlayer, or with the hub's own login key."],
  "hub-accounts": ["Accounts", "Each Claude account's sign-in, setup token and usage, and the Codex accounts beside them."],
  "hub-signin": ["Signing an account in", "Open Claude's sign-in page, paste the code back: the hub does the rest."],
  // The status page `fleetlayer up` opens (status-…), from scripts/screenshots/status.mjs.
  "status-page": ["What's running", "Every service on your laptop, whether it answers, and who hears when one stops."],
  "status-unknown": ["A name nothing runs under", "The status page says so, with what does run here."],
  "status-down": ["A service that isn't answering", "What its address shows while it's down or restarting."],
  // The sign-in service's (signin-…), from scripts/screenshots/signin.mjs.
  "signin-login": ["Signing in", "One passkey signs you in to every service your fleet runs."],
  "signin-invite": ["An invite", "Someone joins your fleet: their name, then a passkey on their device."],
  "signin-home": ["Signed in", "Who you're signed in as, your passkeys, and signing out everywhere."],
  "signin-passkeys": ["Your passkeys", "Each passkey, when it was added and last used; adding or removing one asks for another."],
  "signin-stepup": ["Confirming a request", "Something only you may allow waits for your passkey, even though you're signed in."],
  "signin-device": ["A new device", "Another device asks to approve as you: compare its fingerprints before your passkey says yes."],
  "signin-refused": ["No access", "The fleet's policy decides who may use each service, and says why not."],
  // The iPhone app's, under ios/.
  "ios/sessions": ["Sessions", "Every session on every machine: who needs you, what's working, what's finished."],
  "ios/conversation": ["A conversation", "Read what an agent is doing as it happens, and answer it."],
  "ios/needs-you": ["Needs you", "Everything your agents are waiting on, answered from your phone."],
  "ios/search": ["Search", "Find a session by name, or by anything said in it."],
  "ios/machines": ["Machines", "Each machine in your fleet, its version and how many sessions it runs."],
  "ios/usage": ["Usage", "How much of each subscription is left, and when it runs dry."],
  "ios/settings": ["Settings", "Themes, icons, sizes, and approving from the phone."],
  "ios/approval": ["An approval", "What an agent asks to do, approved with Face ID."],
  "ios/proposal": ["A proposal", "An agent proposes a change to its rules: read it in its own words before you decide."],
  // Fleetlayer Approve for the Mac's, under mac/.
  "mac/approval": ["An approval", "A secret an agent asks for, the command it runs and why, approved with Touch ID."],
  "mac/proposal": ["A proposal", "An agent proposes a change to the fleet's instructions: its reason, then the change."],
  "mac/enrol": ["A new device", "Another of your devices asks to approve as you: check its fingerprints first."],
  "mac/setup": ["Setting up", "Type your fleet's address, then sign in with your passkey."],
  "mac/confirm": ["Confirming this Mac", "The two fingerprints the sign-in page shows too, before your passkey adds the Mac."],
  "mac/ready": ["Ready", "Set up: approval requests open a window of their own."],
  // The Android app's, under android/: the same screens, drawn by Robolectric from the same made-up fleet.
  "android/sessions": ["Sessions", "Every session on every machine: who needs you, what's working, what's finished."],
  "android/conversation": ["A conversation", "Read what an agent is doing as it happens, and answer it."],
  "android/needs-you": ["Needs you", "Everything your agents are waiting on, answered from your phone."],
  "android/search": ["Search", "Find a session by name, or by anything said in it."],
  "android/machines": ["Machines", "Each machine in your fleet, its version and how many sessions it runs."],
  "android/usage": ["Usage", "How much of each subscription is left, and when it runs dry."],
  "android/settings": ["Settings", "Themes, icons, sizes, and approving from the phone."],
  "android/approval": ["An approval", "What an agent asks to do, approved with your fingerprint or face."],
  "android/proposal": ["A proposal", "An agent proposes a change to its rules: read it in its own words before you decide."],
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
