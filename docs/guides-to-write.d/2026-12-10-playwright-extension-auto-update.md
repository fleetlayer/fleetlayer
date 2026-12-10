## The browser extension your agents drive updates itself, and its behaviour changes under you

**What it is:** the Playwright Extension comes from the Chrome Web Store, and Chrome updates it on its own. Version
0.7 (8 Dec 2026) moved its CDP handling into the extension. Before, a tab whose debugger Chrome detached (a password
manager's menu, another extension's frame, even for a moment) stayed the client's and could be attached again. From
0.7 the extension drops the tab and hands it back about 150 ms later. Fleetlayer's bridge took the refusal in between
as "the person moved the tab away" and gave up, so on the person's browser every agent tab on a site with such a
frame was lost within a second of loading. Nothing on the agents' side had changed. A second Chrome profile that
showed no frame looked fine, which made it look like a problem with one site.

**How it was solved:** the cause showed in the bridge's own log, `browser.bridge.log` (not the node log): every
loss was `target_closed`, followed at once by "couldn't get it back (it isn't this session's tab any more)". The
extension's version in the profile's manifest, compared with the upstream source of the two versions, explained why.
The bridge now keeps trying through "not owned" (ten minutes while the person is at the tab, one minute otherwise),
and hides the hand-back from Playwright
(sc-11973).

**Where the knowledge lives now:** the re-attach handling and `ON_CREATED` in `crates/fleetlayer-node/src/browser_bridge.rs`,
and docs/guides/browser.md. For the guide: check the extension's version first when agent tabs start failing all at
once; read the bridge's own log; Fleetlayer for Chrome (`apps/chrome`) is pinned with the node, so it doesn't change
under you.
