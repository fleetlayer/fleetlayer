# Chrome Web Store listing

What the developer dashboard asks for, field by field. Keep it in step with the extension: a new permission needs its
justification here, and a change to what the extension stores or sends changes `docs/chrome-privacy.md` too.

## Store listing

**Name** (from the manifest): Fleetlayer for Chrome

**Short description** (from the manifest, at most 132 characters):
Lets your Fleetlayer agents work in your own Chrome, each in a tab group named after it.

**Description:**

Fleetlayer for Chrome lets the AI agents you run with Fleetlayer use your own Chrome. They're signed in to the
same sites you are, and you can watch every tab they open.

Each agent gets a tab group with its name on it. The side panel shows the agent's chat next to its tabs, so you can
see what it's doing and answer its questions without switching windows. You can also hand an agent one of your own
tabs and let it carry on from there.

Agents only use the tabs they opened and the ones you gave them. Chrome's own pages and other extensions' pages are
off limits.

The extension only talks to programs on your computer and to your own Fleetlayer dashboard. It doesn't send us
anything, and you don't need an account with us.

It's open source under the Apache 2.0 licence. It started as a fork of Microsoft's Playwright Extension and works
with Playwright MCP through Fleetlayer's browser tool. Setup guide: https://fleetlayer.ai/docs/chrome/

**Category:** Developer Tools

**Language:** English

**Icon:** `icons/icon-128.png`

**Screenshots** (1280x800, from the dashboard's demo data, never real names): the side panel with an agent's chat
beside its tab group; the setup view; giving a tab to an agent.

**Official URL:** https://fleetlayer.ai · **Support URL:** https://fleetlayer.ai/docs/chrome/

## Privacy practices

**Single purpose:** Lets AI agents the person runs on their own computer, through Fleetlayer, work in tabs of the
person's Chrome that they can see, and shows each agent's chat beside its tabs.

**Permission justifications:**

- **debugger:** The extension's purpose is to let the person's own agents operate browser tabs. It attaches Chrome's
  debugger only to tabs the agent opened or the person gave it (each in the agent's named tab group), so the agent can
  read the page and click, type and navigate there. It refuses Chrome's pages, other extensions' pages and its own.
- **tabs:** To open the agent's tabs, follow where they navigate, and let the person pick a tab to give an agent.
- **tabGroups:** To put each agent's tabs in a group named after it, so the person sees which agent has which tab.
- **storage:** To keep the browser tool token (so the person's agents connect without asking each time) and the
  address of the person's dashboard.
- **sidePanel:** To show the agent's chat beside its tabs.
- **Host permission, all URLs:** The person's agents work on whichever sites the person asks them to; the extension
  can't know those in advance.

**Remote code:** No. Everything the extension runs is in its package. The side panel shows the person's own
Fleetlayer dashboard in a frame.

**Data usage:** Website content, in the tabs an agent works in, goes to that agent on the person's own computer, which
is the extension's purpose. Declare "Website content". Nothing goes to the publisher (DocSpring, Inc.: the store account is DocSpring's trader account, so the EU listing shows DocSpring's address, email and phone). Certify: not sold, not used or
transferred for purposes unrelated to the single purpose, not used for creditworthiness or lending.

**Privacy policy URL:** https://fleetlayer.ai/docs/chrome-privacy/

## Distribution

Unlisted first (anyone with the link can install it; it isn't in search). Public once Nathan says so.
