# Chrome Web Store listing

What the developer dashboard asks for, field by field. Keep this file in step with the extension. A new permission
needs its justification here. A change to what the extension stores or sends changes `docs/chrome-privacy.md` too.

Before changing any of this copy, load the `humanizer` and `copy-editing` skills. Write one idea per sentence. Never
tack phrases onto a sentence with commas, and never end a phrase on an "it" that points back at the sentence's subject.

## Store listing

**Name** (from the manifest): Fleetlayer for Chrome

**Short description** (from the manifest, at most 132 characters):
Share your browser with your AI agents. Each agent gets its own tab group and a chat in the side panel.

**Description:**

Share your browser with your AI agents.

Fleetlayer for Chrome lets your AI agents use your own Chrome. They're signed in to the same sites
you are, so they can do work that needs your accounts. You can watch every tab they open.

Each agent's tabs go in a tab group with the agent's name. Click the Fleetlayer button and the side panel shows that
agent's chat. You can see what the agent is doing and answer its questions without leaving the page.

You can also give an agent one of your own tabs. Open the side panel on any page and pick the agent.

Agents can only use the tabs they opened and the tabs you gave them. They can't open Chrome's own pages or other
extensions' pages.

The extension only talks to programs on your computer and to your own Fleetlayer dashboard. It doesn't send us
anything, and you don't need an account with us.

Fleetlayer for Chrome is open source under the Apache 2.0 licence. It's based on Microsoft's Playwright Extension and
works with Playwright MCP.

Setup guide: https://fleetlayer.ai/docs/chrome/

**Category:** Developer Tools

**Language:** English

**Icon:** `icons/icon-128.png`

**Screenshots** (1280x800, light mode only, from the dashboard's demo data, never real names): an agent's chat in the
side panel next to the agent's tab group, and the setup screen. Render them at 2x and scale them down, with the
product's own fonts. The chat picture and the marquee tile are made by `scripts/screenshots/chrome-store.mjs` on every
Screenshots run, as VisualCI's `chrome-store/chat-light` and `chrome-store/marquee-light`: retake them by downloading
the newest approved pair.

**Small promo tile** (440x280): the Fleetlayer logo, "Fleetlayer for Chrome" and "Share your browser with your AI
agents." **Marquee promo tile** (1400x560): the same, with "Chat with your agents right in the browser." and the real
side panel.

**Official URL:** https://fleetlayer.ai · **Support URL:** https://fleetlayer.ai/docs/chrome/

## Privacy practices

**Single purpose:** Lets AI agents that the person runs on their own computer use tabs in the person's Chrome, and
shows each agent's chat in the side panel.

**Permission justifications:**

- **debugger:** Agents read and control web pages through Chrome's debugger. The extension only attaches it to tabs
  the agent opened or the person gave the agent. Every one of those tabs is in the agent's tab group. The extension
  never attaches to Chrome's own pages, other extensions' pages or its own pages.
- **tabs:** The extension opens tabs for agents and follows where those tabs navigate. The person also uses it to pick
  a tab to give an agent.
- **tabGroups:** Each agent's tabs go in a tab group with the agent's name. The person can then see which agent has
  which tab.
- **storage:** The extension stores two things. One is the browser tool token, which lets the person's agents connect
  without asking each time. The other is the address of the person's Fleetlayer dashboard.
- **sidePanel:** The side panel shows the agent's chat next to the page the agent is using.
- **Optional host permission:** The extension asks for no site at install. When the person clicks Connect, it asks for
  the site of their own Fleetlayer dashboard only. Chrome then sends the person's dashboard sign-in to the side panel,
  which shows the dashboard's chat. Agents' tabs need no site access, because the debugger reaches them.

**Remote code:** No. Everything the extension runs is in its package. The side panel shows the person's own Fleetlayer
dashboard in a frame.

**Data usage:** Declare "Website content". The extension reads website content in the tabs an agent works in and sends
it to that agent on the person's own computer. That's the extension's purpose. Nothing goes to the publisher. The
publisher is DocSpring, Inc., and the store account is DocSpring's trader account, so the EU listing shows DocSpring's
address, email and phone. Certify that the data isn't sold, isn't used or transferred for purposes unrelated to the
single purpose, and isn't used for creditworthiness or lending.

**Privacy policy URL:** https://fleetlayer.ai/docs/chrome-privacy/

## Distribution

Public, in every region, free.
