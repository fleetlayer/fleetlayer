// Screenshots of the sign-in service for VisualCI: `fleetlayer-signin demo` serves its pages for a made-up person and
// fleet, with a stand-in control plane, on a clock pinned to 1 December 2026, so two runs of the same commit are
// identical and a changed pixel means changed code. Signing in, an invite, signed in, the welcome after an invite,
// the person's passkeys, a request waiting for a passkey, a new device asking to approve, and a service the person may
// not use, and nodes waiting for their keys to be confirmed, in each theme and width.
//
//   node scripts/screenshots/signin.mjs [base URL] [out dir]
//
// Writes <out>/signin-<screen>-<theme>-<width>.png. PLAYWRIGHT_MODULE and CHROMIUM_PATH as in take.mjs.
import { mkdirSync } from "node:fs";

const base = process.argv[2] ?? "http://localhost:7699";
const out = process.argv[3] ?? "screenshots";
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? "playwright");

const challenge = "a-challenge-of-at-least-forty-three-characters-long-01234";
// [name, path, signed in]
const screens = [
  ["login", "/login", false],
  ["invite", "/invite?code=demo-invite", false],
  ["home", "/", true],
  ["welcome", "/?joined=1", true],
  ["passkeys", "/account/passkeys", true],
  ["stepup", "/stepup?tenant=home&approval=ap_registry", true],
  ["device", "/stepup?tenant=home&approval=ap_phone", true],
  [
    "refused",
    "/authorize?response_type=code&client_id=vault&redirect_uri=https%3A%2F%2Fvault.example.com%2F_%2Fauth%2Fcallback" +
      `&scope=openid&state=s&code_challenge=${challenge}&code_challenge_method=S256`,
    true,
  ],
  ["confirm", "/workload/confirm", true],
];
const widths = [
  [1440, 900],
  [390, 844],
];

mkdirSync(out, { recursive: true });
const browser = await chromium.launch(process.env.CHROMIUM_PATH ? { executablePath: process.env.CHROMIUM_PATH } : {});
const host = new URL(base).hostname;

// The whole run gives up after five minutes rather than holding the job to its time limit with nothing in the log.
setTimeout(() => {
  console.error("signin.mjs: still running after five minutes, giving up");
  process.exit(1);
}, 5 * 60 * 1000).unref();

try {
  for (const theme of ["light", "dark"]) {
    for (const [width, height] of widths) {
      for (const signedIn of [false, true]) {
        const context = await browser.newContext({ viewport: { width, height }, colorScheme: theme, deviceScaleFactor: 1 });
        if (signedIn) await context.addCookies([{ name: "fleetlayer-signin", value: "demo-session", domain: host, path: "/" }]);
        const p = await context.newPage();
        p.setDefaultTimeout(20000);
        for (const [name, path, wants] of screens) {
          if (wants !== signedIn) continue;
          await p.goto(base + path, { waitUntil: "load" });
          // Fonts loaded, but never waiting more than ten seconds on them; nothing focused.
          await p.evaluate(() => {
            document.activeElement?.blur();
            return Promise.race([document.fonts.ready, new Promise((ok) => setTimeout(ok, 10000))]);
          });
          console.log(`signin-${name}-${theme}-${width}`);
          await p.screenshot({ path: `${out}/signin-${name}-${theme}-${width}.png`, fullPage: true, animations: "disabled", caret: "hide" });
        }
        // Removing a passkey (sc-12723): the question in its row, then the page's message once it's gone (the page
        // shows it after reloading). Unlinking an account asks the same way.
        if (signedIn) {
          await p.goto(base + "/account/passkeys", { waitUntil: "load" });
          await p.evaluate(() => document.fonts.ready);
          await p.locator(".pk [data-remove]").first().click();
          await p.locator(".pk-confirm:not([hidden])").waitFor();
          await p.evaluate(() => document.activeElement?.blur());
          console.log(`signin-passkeys-remove-${theme}-${width}`);
          await p.screenshot({ path: `${out}/signin-passkeys-remove-${theme}-${width}.png`, fullPage: true, animations: "disabled", caret: "hide" });
          await p.evaluate(() => sessionStorage.setItem("fleetlayer-message", JSON.stringify(["success",
            "Passkey removed: it no longer signs you in, and the browsers it signed in are signed out."])));
          await p.goto(base + "/account/passkeys", { waitUntil: "load" });
          await p.evaluate(() => document.fonts.ready);
          await p.locator("#msg.is-ok:not([hidden])").waitFor({ timeout: 5000 }).catch(() => {
            throw new Error(`signin passkeys removed, ${theme} ${width}px: the message didn't show after the reload`);
          });
          console.log(`signin-passkeys-removed-${theme}-${width}`);
          await p.screenshot({ path: `${out}/signin-passkeys-removed-${theme}-${width}.png`, fullPage: true, animations: "disabled", caret: "hide" });
        }
        await context.close();
      }
    }
  }
} finally {
  await browser.close();
}
