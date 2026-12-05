// On a phone the sidebar is a menu: the button opens it over the page; a tap outside it, a link in it or Escape
// closes it.
(() => {
  const btn = document.querySelector(".menu-btn");
  const side = document.getElementById("side");
  const scrim = document.querySelector(".scrim");
  if (!btn || !side || !scrim) return;
  const set = (open) => {
    document.body.dataset.nav = open ? "open" : "";
    btn.setAttribute("aria-expanded", String(open));
    scrim.hidden = !open;
    if (open) (side.querySelector('[aria-current="page"]') || side.querySelector("a")).focus();
  };
  btn.addEventListener("click", () => set(btn.getAttribute("aria-expanded") !== "true"));
  scrim.addEventListener("click", () => set(false));
  side.addEventListener("click", (e) => { if (e.target.closest("a")) set(false); });
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && btn.getAttribute("aria-expanded") === "true") { set(false); btn.focus(); }
  });
})();

// The live view: fetch the page's <main> again every few seconds and swap it in when it changed. Paused while the tab
// is hidden or while someone is pressing a button in it; a lost sign-in reloads the page (to sign in again).
(() => {
  const main = document.getElementById("main");
  const live = document.querySelector(".live");
  const label = live && live.querySelector(".live-label");
  if (!main || !main.dataset.refresh) return;
  const EVERY = 5000;
  let last = main.innerHTML;
  let busy = false;
  let timer = null;

  // A message after an action is shown once: drop ?msg= from the address so a reload doesn't show it again.
  if (location.search.includes("msg=")) {
    const u = new URL(location.href);
    u.searchParams.delete("msg");
    history.replaceState(null, "", u.pathname + u.search);
  }

  const state = (s, text) => {
    if (!live) return;
    live.dataset.state = s;
    if (label) label.textContent = text;
  };

  async function tick() {
    if (document.hidden || busy) return;
    if (main.contains(document.activeElement) && document.activeElement.matches("button, input, a.btn")) return;
    busy = true;
    try {
      const res = await fetch(main.dataset.refresh, { credentials: "same-origin", headers: { Accept: "text/html" } });
      if (res.redirected || res.status === 401 || res.status === 403) {
        location.reload();
        return;
      }
      if (!res.ok) throw new Error(String(res.status));
      const html = await res.text();
      // The callout from an action belongs to the first view only.
      if (html !== last) {
        const y = window.scrollY;
        main.innerHTML = html;
        last = html;
        window.scrollTo(0, y);
        state("updated", "Live");
        setTimeout(() => state("on", "Live"), 900);
      } else {
        state("on", "Live");
      }
    } catch {
      state("off", "Reconnecting");
    } finally {
      busy = false;
    }
  }

  const start = () => { if (!timer) timer = setInterval(tick, EVERY); };
  const stop = () => { clearInterval(timer); timer = null; };
  document.addEventListener("visibilitychange", () => (document.hidden ? stop() : (tick(), start())));
  start();
})();

// The Architecture page's exports. Auto follows the reader's setting, so the export takes the theme they see; Export
// PNG draws the standalone SVG (fonts inside) on a canvas at twice its size and downloads that.
(() => {
  const dark = () => window.matchMedia("(prefers-color-scheme: dark)").matches;
  const resolve = (href) => {
    const u = new URL(href, location.href);
    if (u.searchParams.get("theme") === "auto") u.searchParams.set("theme", dark() ? "dark" : "light");
    return u;
  };
  document.addEventListener("click", async (e) => {
    const svgLink = e.target.closest("[data-arch-export]");
    if (svgLink) {
      svgLink.href = resolve(svgLink.getAttribute("href")).pathname + resolve(svgLink.getAttribute("href")).search;
      return;
    }
    const btn = e.target.closest("[data-arch-png]");
    if (!btn) return;
    btn.classList.add("is-loading");
    try {
      const u = resolve(btn.dataset.archPng);
      const res = await fetch(u, { credentials: "same-origin" });
      if (!res.ok) throw new Error(String(res.status));
      const url = URL.createObjectURL(new Blob([await res.text()], { type: "image/svg+xml" }));
      const img = new Image();
      await new Promise((ok, fail) => { img.onload = ok; img.onerror = fail; img.src = url; });
      const canvas = document.createElement("canvas");
      canvas.width = img.naturalWidth * 2;
      canvas.height = img.naturalHeight * 2;
      canvas.getContext("2d").drawImage(img, 0, 0, canvas.width, canvas.height);
      URL.revokeObjectURL(url);
      const png = await new Promise((ok) => canvas.toBlob(ok, "image/png"));
      const a = document.createElement("a");
      a.href = URL.createObjectURL(png);
      a.download = `fleet-architecture-${u.searchParams.get("layout")}-${u.searchParams.get("theme")}.png`;
      a.click();
      setTimeout(() => URL.revokeObjectURL(a.href), 1000);
    } catch {
      btn.textContent = "Export failed";
    } finally {
      btn.classList.remove("is-loading");
    }
  });
})();

// New session: choosing a machine shows its harnesses, managers and folders (the form works without script too).
document.querySelectorAll("select[data-autosubmit]").forEach((s) => s.addEventListener("change", () => s.form.requestSubmit()));
