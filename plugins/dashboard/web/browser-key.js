// Signing in with this browser's own key (docs/browser-keys.md). The key is an ECDSA P-256 key the browser makes and
// can't export, kept in IndexedDB for this dashboard's origin only. A paired key signs a single-use challenge and the
// dashboard asks the control plane who it is; an unpaired one is shown as a code for the Fleetlayer app, and the page
// keeps trying to sign in until the app has paired it. After signing out, the page waits for a click before signing in
// again, so a shared computer stays signed out.
(() => {
  const SIGNED_OUT = "fleetlayer-signed-out";
  if (document.getElementById("signed-out")) {
    try { sessionStorage.setItem(SIGNED_OUT, "1"); } catch { /* storage turned off: nothing to remember */ }
    return;
  }
  const root = document.getElementById("browser-key");
  if (!root || root.dataset.demo) return;
  const status = document.getElementById("pair-status");
  const box = document.getElementById("pair-code");
  const qr = document.getElementById("pair-qr");
  const fp = document.getElementById("pair-fp");
  const text = document.getElementById("pair-text");
  const copy = document.getElementById("pair-copy");
  const fresh = document.getElementById("pair-new");
  const again = document.getElementById("pair-again");
  const EVERY = 3000;
  const GIVE_UP = 15 * 60 * 1000;
  const say = (s) => { status.textContent = s; };

  const db = () => new Promise((ok, fail) => {
    const r = indexedDB.open("fleetlayer-dashboard", 1);
    r.onupgradeneeded = () => r.result.createObjectStore("keys");
    r.onsuccess = () => ok(r.result);
    r.onerror = () => fail(r.error);
  });
  const store = async (mode, act) => {
    const d = await db();
    return new Promise((ok, fail) => {
      const r = act(d.transaction("keys", mode).objectStore("keys"));
      r.onsuccess = () => ok(r.result);
      r.onerror = () => fail(r.error);
    });
  };
  const b64 = (buf) => btoa(String.fromCharCode(...new Uint8Array(buf)))
    .replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  const post = (path, body) => fetch(path, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
    credentials: "same-origin",
  });
  const line = (name, value) => `${name} ${new TextEncoder().encode(value).length}:${value}\n`;

  // This browser's key, made the first time (the private half never leaves the browser).
  const key = async (renew) => {
    let k = renew ? null : await store("readonly", (s) => s.get("browser"));
    if (!k) {
      const pair = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, false, ["sign"]);
      k = { privateKey: pair.privateKey, pub: b64(await crypto.subtle.exportKey("raw", pair.publicKey)) };
      await store("readwrite", (s) => s.put(k, "browser"));
    }
    return k;
  };

  // What this browser calls itself, for the app's list of paired browsers.
  const label = () => {
    const ua = navigator.userAgent;
    const browser = /Edg\//.test(ua) ? "Edge" : /Firefox\//.test(ua) ? "Firefox" : /Chrome\//.test(ua) ? "Chrome"
      : /Safari\//.test(ua) ? "Safari" : "A browser";
    const os = /iPhone|iPad/.test(ua) ? "iPhone or iPad" : /Mac OS X/.test(ua) ? "Mac" : /Windows/.test(ua) ? "Windows"
      : /Android/.test(ua) ? "Android" : /Linux/.test(ua) ? "Linux" : "";
    return os ? `${browser} on ${os}` : browser;
  };

  // "in", "unpaired" or "error".
  const signIn = async (k) => {
    const r = await post("/_/browser/challenge", { key: k.pub });
    if (r.status === 403) return "unpaired";
    if (!r.ok) return "error";
    const c = await r.json();
    const msg = "fleetlayer browser login v1\n" + line("plane", c.plane) + line("origin", c.origin) + line("kid", c.kid)
      + line("challenge", c.challenge);
    const sig = await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, k.privateKey, new TextEncoder().encode(msg));
    const v = await post("/_/browser/verify", { key: k.pub, challenge: c.challenge, sig: b64(sig) });
    if (v.ok) {
      say("Signed in.");
      // Only a page of this dashboard's
      const next = new URL(root.dataset.next || "/", location.origin);
      location.assign(next.origin === location.origin ? next.pathname + next.search + next.hash : "/");
      return "in";
    }
    return v.status === 403 ? "unpaired" : "error";
  };

  const show = async (k) => {
    const r = await post("/_/browser/code", { key: k.pub, label: label() });
    if (!r.ok) { say("The dashboard can't make this browser's code right now. Try again in a minute."); return; }
    const c = await r.json();
    // The SVG is the dashboard's own, drawn from the code.
    qr.innerHTML = c.svg;
    fp.textContent = c.fingerprint;
    text.value = c.code;
    box.hidden = false;
    say("Waiting for the app to pair this browser.");
  };

  let timer = null;
  const run = async (renew) => {
    clearTimeout(timer);
    try {
      const k = await key(renew);
      const first = await signIn(k);
      if (first === "in") return;
      if (first === "error") say("The control plane isn't answering. Still trying.");
      await show(k);
      const started = Date.now();
      const again = async () => {
        if (Date.now() - started > GIVE_UP) { say("Stopped waiting. Reload the page to try again."); return; }
        const r = await signIn(k).catch(() => "error");
        if (r !== "in") timer = setTimeout(again, EVERY);
      };
      timer = setTimeout(again, EVERY);
    } catch {
      say("This browser can't keep a key for the dashboard (private browsing, or storage turned off).");
    }
  };

  copy.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(text.value);
      copy.textContent = "Copied";
    } catch {
      copy.textContent = "Copy it by hand: the browser refused";
    }
    setTimeout(() => { copy.textContent = "Copy code"; }, 2000);
  });
  fresh.addEventListener("click", () => run(true));
  let signedOut = false;
  try { signedOut = sessionStorage.getItem(SIGNED_OUT) === "1"; } catch { /* storage turned off */ }
  if (signedOut) {
    say("You signed out.");
    again.hidden = false;
    again.addEventListener("click", () => {
      try { sessionStorage.removeItem(SIGNED_OUT); } catch { /* storage turned off */ }
      again.hidden = true;
      say("Checking this browser's key.");
      run(false);
    });
  } else {
    run(false);
  }
})();
