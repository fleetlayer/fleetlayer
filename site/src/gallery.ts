// The screenshots on /screenshots/, from VisualCI's public gallery of this repo's project (visualci.yml, `gallery:`):
// the approved shots on main, each at a stable URL that updates when a change is approved. Read at build time, so the
// page itself needs nothing from VisualCI but the images. https://visualci.com/docs/gallery/
//
// A shot's name says how it pairs: `<screen>-<light|dark>[-<width>]`, under a group's folder (`ios/`, `mac/`) or at the
// top (the dashboard's, from scripts/screenshots/take.mjs, the pages site's, `pages-…`, from pages.mjs, the AI auth
// hub's, `hub-…`, from hub.mjs, the status page's, `status-…`, from status.mjs, and sign-in's, `signin-…`, from signin.mjs). Light and dark, desktop and phone, are separate shots.

export const MANIFEST = "https://app.visualci.com/g/docspring/fleetlayer.json";

/** A shot's stable URL in the gallery (`overview-light-1440`): it shows the latest approved version on main. */
export function visualci(shot: string): string {
  return `https://app.visualci.com/g/docspring/fleetlayer/${shot}.png`;
}

export type Theme = "light" | "dark";
export type Size = "desktop" | "phone";

export interface Image {
  url: string;
  width: number;
  height: number;
  /** A window (the Mac app's), shown whole and centred in its card rather than filling it. */
  window?: boolean;
}

export interface Screen {
  key: string;
  title: string;
  caption?: string;
  /** Where it goes in the group: its name with the group's folder (`ios/usage`). */
  rank: string;
  /** shots[size][theme]; a screen may lack some. */
  shots: Partial<Record<Size, Partial<Record<Theme, Image>>>>;
}

export interface Group {
  name: string;
  title: string;
  slug: string;
  sizes: Size[];
  screens: Screen[];
}

interface ManifestItem {
  name: string;
  url: string;
  width: number;
  height: number;
}
interface Manifest {
  groups: { name: string; title?: string; items: ManifestItem[] }[];
}

// Titles, captions and order for the screens we know; anything new comes after them, under its own name.
const KNOWN: Record<string, [string, string]> = {
  overview: ["Overview", "What needs you, every machine with its sessions, and the newest events."],
  sessions: ["Sessions", "Every running session: waiting on you, working, idle or done, with its latest summary."],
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
  "pages-page": ["A page", "What an agent wrote for you: screenshots, results and what it needs you to decide."],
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
  "android/search": ["Search", "Find a session by name, or by anything said in it."],
  "android/machines": ["Machines", "Each machine in your fleet, its version and how many sessions it runs."],
  "android/usage": ["Usage", "How much of each subscription is left, and when it runs dry."],
  "android/settings": ["Settings", "Themes, icons, sizes, and approving from the phone."],
  "android/approval": ["An approval", "What an agent asks to do, approved with your fingerprint or face."],
  "android/proposal": ["A proposal", "An agent proposes a change to its rules: read it in its own words before you decide."],
};
// The groups in the order the page shows them; a group VisualCI adds later comes after these.
const GROUPS = ["Web", "Architecture", "iPhone", "Android", "Mac approver", "Pages", "AI Auth Hub", "SSO Sign-in", "Status page"];
const ORDER = Object.keys(KNOWN);

const SHOT = /^(?<screen>.+?)-(?<theme>light|dark)(?:-(?<width>\d+))?$/;

function titled(key: string): string {
  return key.replace(/[-_]+/g, " ").replace(/^./, (c) => c.toUpperCase());
}

export function group(manifest: Manifest): Group[] {
  return manifest.groups
    .map((g) => {
      const screens = new Map<string, Screen>();
      for (const item of g.items) {
        const path = item.name.replace(/\.(png|jpe?g|webp)$/, "").split("/");
        const base = path.pop()!;
        const folder = path.length ? path.join("/") + "/" : "";
        const m = SHOT.exec(base);
        if (!m?.groups) continue; // not a pair we can show
        const { screen, theme, width } = m.groups;
        // A phone's screen is under 1000 points wide. A shot with no width is the group's only size: a phone's (iOS,
        // Android), or a desktop's for the Mac app's windows (mac/), which are shown whole in a desktop-shaped card.
        const isWindow = folder.startsWith("mac/");
        const size: Size = width ? (Number(width) >= 1000 ? "desktop" : "phone") : isWindow ? "desktop" : "phone";
        const known = KNOWN[folder + screen] ?? KNOWN[screen];
        const entry =
          screens.get(screen) ??
          { key: screen, title: known?.[0] ?? titled(screen), caption: known?.[1], shots: {}, rank: folder + screen };
        (entry.shots[size] ??= {})[theme as Theme] = { url: item.url, width: item.width, height: item.height, ...(isWindow && { window: true }) };
        screens.set(screen, entry);
      }
      const rank = (k: string) => (ORDER.includes(k) ? ORDER.indexOf(k) : ORDER.length);
      const list = [...screens.values()].sort((a, b) => rank(a.rank) - rank(b.rank) || a.key.localeCompare(b.key));
      const sizes = (["desktop", "phone"] as Size[]).filter((s) => list.some((sc) => sc.shots[s]));
      return {
        name: g.name,
        title: g.title ?? g.name,
        slug: g.name.toLowerCase().replace(/[^a-z0-9]+/g, "-"),
        sizes,
        screens: list,
      };
    })
    .filter((g) => g.screens.length > 0)
    .sort((a, b) => groupRank(a.name) - groupRank(b.name));
}

function groupRank(name: string): number {
  return GROUPS.includes(name) ? GROUPS.indexOf(name) : GROUPS.length;
}

/** The gallery's groups. When VisualCI can't be read at build time (down, or its gallery being rebuilt), the site's
 * build fails rather than publish a page without its screenshots. */
export async function load(): Promise<Group[]> {
  let last: unknown;
  for (let attempt = 1; attempt <= 3; attempt++) {
    try {
      const res = await fetch(MANIFEST, { signal: AbortSignal.timeout(20000) });
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const groups = group((await res.json()) as Manifest);
      if (groups.length === 0) throw new Error("no screenshots in it");
      return groups;
    } catch (e) {
      last = e;
      await new Promise((r) => setTimeout(r, attempt * 2000));
    }
  }
  throw new Error(`The screenshots page reads ${MANIFEST} at build time, and couldn't: ${last}`);
}
