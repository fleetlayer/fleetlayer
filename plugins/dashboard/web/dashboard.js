// Swaps in fresh HTML but keeps the question cards ([data-keep]) the person is filling in or sending, or has the
// focus in, when the fresh HTML still has them (sc-10503): the live view mustn't wipe a half-written answer, and a new
// card arriving mustn't take the cursor out of the one being typed in. A kept fold (a <details> with data-keep, such
// as the form that moves sessions to another model) is kept while it's open, ticks and all (Nathan, 8 Dec 2026: it
// closed itself every time the page refreshed).
function swapKeeping(target, html) {
  const kept = new Map();
  const active = document.activeElement;
  target.querySelectorAll("[data-keep]").forEach((el) => {
    if (el.dataset.dirty || el.open || el.querySelector(".is-sending") || el.contains(active)) kept.set(el.dataset.keep, el);
  });
  const caret = active && "selectionStart" in active ? [active.selectionStart, active.selectionEnd] : null;
  target.innerHTML = html;
  kept.forEach((el, key) => {
    const fresh = [...target.querySelectorAll("[data-keep]")].find((n) => n.dataset.keep === key);
    if (fresh) fresh.replaceWith(el);
  });
  // Taking the card out and putting it back loses the focus: give it back, caret and all.
  if (active && active !== document.activeElement && target.contains(active)) {
    active.focus({ preventScroll: true });
    if (caret) try { active.setSelectionRange(caret[0], caret[1]); } catch { /* not a text field */ }
  }
}

// The counts in the sidebar: questions waiting on the viewer, and requests they may decide. Every change (the live
// stream, a refreshed view, an answer sent from this page) comes through here, and is announced as the
// `fleetlayer:counts` event on document, {questions, approvals} (numbers), for whatever else shows them (the tab's icon).
const setCounts = (() => {
  const now = { questions: null, approvals: null };
  const show = (attr, href, n) => {
    let els = [...document.querySelectorAll(`[${attr}]`)];
    if (!els.length && n > 0) {
      const link = document.querySelector(`.side-nav a[href="${href}"]`);
      if (!link) return;
      const c = document.createElement("span");
      c.className = "nav-count";
      c.setAttribute(attr, "");
      link.append(c);
      els = [c];
    }
    els.forEach((c) => {
      c.textContent = n > 0 ? String(n) : "";
      c.hidden = !(n > 0);
      c.setAttribute("aria-label", `${n} waiting`);
    });
  };
  return (counts) => {
    let changed = false;
    for (const k of ["questions", "approvals"]) {
      const n = counts[k];
      if (n === null || n === undefined || Number.isNaN(Number(n))) continue;
      if (now[k] !== Number(n)) {
        now[k] = Number(n);
        changed = true;
      }
    }
    if (!changed) return;
    show("data-questions", "/questions", now.questions ?? 0);
    show("data-approvals", "/approvals", now.approvals ?? 0);
    document.dispatchEvent(new CustomEvent("fleetlayer:counts", { detail: { questions: now.questions ?? 0, approvals: now.approvals ?? 0 } }));
  };
})();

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

// The tab's icon and title: how many things the person can answer here (questions, prompts, requests for their
// approval), drawn by the tab badge Quietdeck shares (crates/fleetlayer-tab-badge). The page comes with the count
// (data-waiting); every change after arrives as the `fleetlayer:counts` event (setCounts above), hidden tab or not:
// the live stream stays open while the tab is hidden.
(() => {
  const body = document.body;
  if (!body || body.dataset.waiting === undefined) return;
  const title = document.title.replace(/^\(\d+\+?\) /, "");
  const badge = import("/_/assets/tab-badge.js");
  let shown = null;
  const tab = (n) => {
    if (n === shown) return;
    shown = n;
    body.dataset.waiting = String(n);
    badge
      .then((m) => m.setTabBadge(n, { icon: "/_/assets/icon.svg", title, font: '"Inter Variable", sans-serif' }))
      .catch(() => undefined);
  };
  if (Number(body.dataset.waiting) > 0) tab(Number(body.dataset.waiting));
  document.addEventListener("fleetlayer:counts", (e) => {
    const d = e.detail || {};
    if (Number.isInteger(d.questions) && Number.isInteger(d.approvals)) tab(d.questions + d.approvals);
  });
  // A page without the live view (a session's) hears the live stream for the counts alone, where the page names one
  // (not in a frozen demo, whose open stream would keep its screenshots from ever going quiet).
  const main = document.getElementById("main");
  // A stream the browser gave up on is opened again after a few seconds, and at once when the page is looked at again.
  if (window.EventSource && main && main.dataset.stream && !main.dataset.refresh) {
    let counts = null;
    const listen = () => {
      if (counts && counts.readyState !== EventSource.CLOSED) return;
      counts = new EventSource(main.dataset.stream);
      counts.addEventListener("live", (e) => {
        try {
          const d = JSON.parse(e.data);
          if (d.up) setCounts({ questions: d.questions, approvals: d.approvals });
        } catch {
          // Not a count: nothing to show.
        }
      });
      counts.addEventListener("error", function () {
        if (this.readyState === EventSource.CLOSED) setTimeout(listen, 5000);
      });
    };
    listen();
    const again = () => { if (!document.hidden) listen(); };
    document.addEventListener("visibilitychange", again);
    window.addEventListener("focus", again);
    window.addEventListener("online", again);
  }
})();

// The live view: fetch the page's <main> again and swap it in when it changed. The live stream (/_/live, server-sent
// events) says at once when a question or a request is asked or answered; then the view is fetched straight away.
// Everything else a page shows still comes every few seconds, and the Questions and Approvals pages, which the stream
// covers, look only slowly while it's up. When the stream drops (a restart) the browser reconnects within seconds and
// the view is fetched once, for whatever was missed. Paused while the tab is hidden; a lost sign-in reloads the page
// (to sign in again).
(() => {
  const main = document.getElementById("main");
  const live = document.querySelector(".live");
  const label = live && live.querySelector(".live-label");
  if (!main || !main.dataset.refresh) return;
  const EVERY = 5000;
  // A page the stream covers, while the stream is up: only this often, in case an event was lost.
  const SLOWLY = 60000;
  const covered = "streamCovers" in main.dataset;
  let last = main.innerHTML;
  let busy = false;
  let again = false;
  let timer = null;
  let streaming = false;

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

  // `now`: asked for by the stream, so it goes even while the person is typing (their card is kept, focus and all).
  async function tick(now) {
    if (document.hidden) return;
    if (busy) { if (now) again = true; return; }
    const a = document.activeElement;
    if (!now && main.contains(a) && a.matches("button, input, textarea, a.btn") && !a.closest("[data-keep]")) return;
    busy = true;
    try {
      const res = await fetch(main.dataset.refresh, { credentials: "same-origin", headers: { Accept: "text/html" } });
      if (res.redirected || res.status === 401 || res.status === 403) {
        location.reload();
        return;
      }
      if (!res.ok) throw new Error(String(res.status));
      // The questions, and the requests this person may decide: what the tab's count has besides them.
      const q = res.headers.get("x-fleetlayer-questions");
      const w = res.headers.get("x-fleetlayer-waiting");
      setCounts(q !== null && w !== null ? { questions: q, approvals: Number(w) - Number(q) } : { questions: q });
      const html = await res.text();
      // The callout from an action belongs to the first view only.
      if (html !== last) {
        const y = window.scrollY;
        swapKeeping(main, html);
        last = html;
        window.scrollTo(0, y);
        state("updated", "Live");
        setTimeout(() => state(streaming || !main.dataset.stream || !window.EventSource ? "on" : "off", streaming || !main.dataset.stream || !window.EventSource ? "Live" : "Reconnecting"), 900);
      } else if (streaming || !main.dataset.stream || !window.EventSource) {
        state("on", "Live");
      }
    } catch {
      state("off", "Reconnecting");
    } finally {
      busy = false;
      if (again) { again = false; tick(true); }
    }
  }

  const every = () => (streaming && covered ? SLOWLY : EVERY);
  const schedule = () => {
    clearTimeout(timer);
    timer = document.hidden ? null : setTimeout(() => { tick(false); schedule(); }, every());
  };

  // The stream. A message whose version moved means what waits on the viewer changed: look now. The first message
  // after a reconnect looks too, for anything missed while it was down.
  let source = null;
  let seen = null;
  let catchUp = false;
  const open = () => {
    if (!window.EventSource || !main.dataset.stream || source) return;
    source = new EventSource(main.dataset.stream);
    source.addEventListener("live", (e) => {
      let d;
      try { d = JSON.parse(e.data); } catch { return; }
      if (!d.up) {
        streaming = false;
        state("off", "Reconnecting");
        return;
      }
      const was = streaming;
      streaming = true;
      // The page was drawn before the stream's first read: look again if that read found something else.
      const drawn = Number(document.querySelector("[data-questions]")?.textContent || 0);
      setCounts({ questions: d.questions, approvals: d.approvals });
      if (!d.version) return;
      if (catchUp || (seen !== null && d.version !== seen) || (seen === null && drawn !== d.questions)) tick(true);
      else state("on", "Live");
      catchUp = false;
      seen = d.version;
      if (!was) schedule();
    });
    source.addEventListener("error", () => {
      if (streaming) catchUp = true;
      streaming = false;
      state("off", "Reconnecting");
      // A refusal closes it for good (signed out): the poll finds out and reloads. Otherwise the browser reconnects.
      if (source.readyState === EventSource.CLOSED) {
        source = null;
        catchUp = true;
        setTimeout(open, 5000);
      }
      schedule();
    });
  };

  // Hidden, the view isn't fetched (tick returns), but the stream stays open: its counts keep the tab's icon current,
  // which is when that matters (a pinned tab in the background), at the cost of one idle connection.
  // Coming back (the tab shown again, the window focused, the page restored from the back-forward cache, the network
  // back) always looks at once, even with focus left in an answer box (its card is kept). After a while away the
  // stream is opened afresh: a laptop's sleep can leave it looking open while nothing arrives (Nathan, 8 Dec 2026: "I
  // came back to the page and it was stale").
  let away = 0;
  const AWHILE = 30000;
  const wake = () => {
    if (document.hidden) return;
    if (source && (source.readyState === EventSource.CLOSED || (away && Date.now() - away > AWHILE))) {
      source.close();
      source = null;
      streaming = false;
      catchUp = true;
    }
    away = 0;
    open();
    tick(true);
    schedule();
  };
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) { clearTimeout(timer); timer = null; away = Date.now(); return; }
    wake();
  });
  window.addEventListener("blur", () => { if (!away) away = Date.now(); });
  window.addEventListener("focus", wake);
  window.addEventListener("online", wake);
  window.addEventListener("pageshow", (e) => { if (e.persisted) { away = 1; wake(); } });
  open();
  schedule();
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

// A session's chat (sc-9814): new messages come in while the page is open. Every few seconds (more often while the
// agent works) it asks for the rows from the last one shown on, and swaps them in, so a fold of tool calls grows and a
// turn's end gets its Done. It keeps the reader's place: at the bottom it follows; scrolled up, a Latest button. Older
// messages load as the Earlier link comes into view. Times show in the reader's own zone.
(() => {
  const chat = document.querySelector("[data-chat]");
  const rows = chat && chat.querySelector(".chat-rows");
  if (!chat || !rows) return;
  const url = chat.dataset.chat;
  const epoch = chat.dataset.epoch || "";
  const jump = chat.querySelector(".chat-jump");
  const status = document.getElementById("session-status");
  let busy = chat.dataset.busy === "true";
  let offset = Number(chat.dataset.offset || 0);
  let timer = null;
  // The prompt this page last answered: its card isn't put back while the fleet still shows it.
  let answered = null;
  let inflight = false;
  let tail = null;

  const day = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit" });
  const older = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
  const full = new Intl.DateTimeFormat(undefined, { dateStyle: "full", timeStyle: "short" });
  const localTimes = (root) => {
    const today = new Date().toDateString();
    root.querySelectorAll("time[datetime]").forEach((t) => {
      const d = new Date(t.getAttribute("datetime"));
      if (Number.isNaN(d.getTime())) return;
      t.textContent = (d.toDateString() === today ? day : older).format(d);
      t.title = full.format(d);
    });
  };

  const page = document.documentElement;
  const atBottom = () => window.innerHeight + window.scrollY >= page.scrollHeight - 96;
  const toBottom = () => window.scrollTo(0, page.scrollHeight);
  const fetchJson = async (q) => {
    const res = await fetch(`${url}?${q}`, { credentials: "same-origin", headers: { Accept: "application/json" } });
    if (res.redirected || res.status === 401 || res.status === 403) {
      location.reload();
      throw new Error("signed out");
    }
    if (!res.ok) throw new Error(String(res.status));
    const data = await res.json();
    if (data.reset) {
      location.reload();
      throw new Error("replaced");
    }
    return data;
  };
  const nodes = (html) => {
    const t = document.createElement("template");
    t.innerHTML = html;
    localTimes(t.content);
    return t.content;
  };

  async function tick() {
    timer = null;
    if (document.hidden) return;
    if (inflight) return schedule();
    inflight = true;
    try {
      const last = rows.lastElementChild;
      const from = last ? Number(last.dataset.at) : 0;
      const data = await fetchJson(`after=${from}&epoch=${encodeURIComponent(epoch)}`);
      busy = Boolean(data.busy);
      if (status && data.status && status.innerHTML !== data.status) status.innerHTML = data.status;
      const queue = document.getElementById("chat-queue");
      if (queue && typeof data.queue === "string" && queue.outerHTML !== data.queue) queue.outerHTML = data.queue;
      // A new prompt, or none any more: the card is replaced only then, so what the person has ticked stays.
      const card = document.getElementById("chat-prompt");
      const shownId = card && (data.promptId || "") === answered ? card.dataset.prompt : data.promptId || "";
      if (card && typeof data.prompt === "string" && card.dataset.prompt !== shownId && !card.querySelector(".is-sending")) {
        card.outerHTML = data.prompt;
      }
      // The questions it asked without stopping: replaced when the versions shown change, keeping one being answered.
      const forms = document.getElementById("chat-forms");
      if (forms && typeof data.forms === "string" && forms.dataset.forms !== (data.formsKey || "")) {
        const t = document.createElement("template");
        t.innerHTML = data.forms;
        const fresh = t.content.firstElementChild;
        if (fresh) {
          swapKeeping(forms, fresh.innerHTML);
          forms.dataset.forms = fresh.dataset.forms || "";
        }
      }
      const stop = chat.querySelector(".composer-stop");
      if (stop) stop.hidden = !busy;
      if (data.html !== tail) {
        const pinned = atBottom();
        const open = new Set([...rows.querySelectorAll("details[open]")].map((d) => d.closest("li.msg").id + "|" + [...d.closest("li.msg").querySelectorAll("details")].indexOf(d)));
        const fullImages = new Set([...rows.querySelectorAll(".chat-image.is-full img")].map((i) => i.getAttribute("src")));
        [...rows.children].filter((r) => Number(r.dataset.at) >= from).forEach((r) => r.remove());
        const fresh = nodes(data.html);
        rows.append(fresh);
        settlePending();
        rows.querySelectorAll("li.msg").forEach((li) => {
          li.querySelectorAll("details").forEach((d, i) => { if (open.has(li.id + "|" + i)) d.open = true; });
        });
        rows.querySelectorAll(".chat-image img").forEach((i) => { if (fullImages.has(i.getAttribute("src"))) i.closest(".chat-image").classList.add("is-full"); });
        const empty = chat.querySelector(".chat-empty");
        if (empty && rows.children.length) empty.remove();
        const grew = tail !== null;
        tail = data.html;
        if (pinned) toBottom();
        else if (grew && jump) jump.hidden = false;
      }
    } catch {
      // Tried again at the next tick.
    } finally {
      inflight = false;
      schedule();
    }
  }
  const schedule = () => {
    if (timer || document.hidden) return;
    timer = setTimeout(tick, busy ? 1500 : 4000);
  };
  // Back in view: one look now, in place of the wait (never a second chain of looks beside the first).
  document.addEventListener("visibilitychange", () => {
    clearTimeout(timer);
    timer = null;
    if (!document.hidden) tick();
  });
  // A picture or a font that arrives after the page opened makes it taller: a reader at the newest message stays there.
  let stuck = false;
  window.addEventListener("scroll", () => {
    stuck = atBottom();
    if (jump && !jump.hidden && stuck) jump.hidden = true;
  }, { passive: true });
  const settle = () => { if (stuck) toBottom(); };
  rows.addEventListener("load", settle, true);
  if (document.fonts) document.fonts.ready.then(settle);
  if (jump) jump.addEventListener("click", () => { jump.hidden = true; toBottom(); });

  // What the person sent, shown at once until the transcript has it (a row of theirs written after they sent it).
  const pendingList = () => {
    let l = chat.querySelector(".chat-pending");
    if (!l) {
      l = document.createElement("ol");
      l.className = "chat-pending";
      rows.after(l);
    }
    return l;
  };
  const settlePending = () => {
    const l = chat.querySelector(".chat-pending");
    if (!l) return;
    const theirs = [...rows.querySelectorAll("li.msg-user time[datetime]")].map((t) => Date.parse(t.getAttribute("datetime")));
    l.querySelectorAll("li").forEach((li) => {
      const sent = Number(li.dataset.sent) - 5000;
      if (!theirs.some((t) => t >= sent)) return;
      li.querySelectorAll("img[src^='blob:']").forEach((i) => URL.revokeObjectURL(i.src));
      li.remove();
    });
  };

  // The message box: Enter sends (Shift+Enter starts a new line), the draft is kept per session in this browser, and
  // Stop and Send now go the same way. Without script the form still posts.
  const form = chat.querySelector(".composer");
  if (form) {
    const box = form.querySelector(".composer-text");
    const note = form.querySelector(".composer-note");
    const send = form.querySelector(".composer-send");
    const key = `fleetlayer-draft:${form.dataset.draft}`;
    const save = () => { try { if (box.value) localStorage.setItem(key, box.value); else localStorage.removeItem(key); } catch { /* private mode */ } };
    const grow = () => { box.style.height = "auto"; box.style.height = `${Math.min(box.scrollHeight, 240)}px`; };
    try { const d = localStorage.getItem(key); if (d && !box.value) box.value = d; } catch { /* private mode */ }
    grow();
    const tell = (ok, words) => {
      note.textContent = "";
      const span = document.createElement("span");
      span.className = ok ? "is-ok" : "is-bad";
      span.textContent = words;
      note.append(span);
    };
    // The ID of a message whose send seemed to fail, kept for its retry (the control plane never types one twice);
    // changing the message makes it a new one.
    let retryId = null;
    box.addEventListener("input", () => { grow(); save(); retryId = null; });

    // Pictures (sc-9814, stage 4) and files (stage 5): picked, pasted or dropped. Each picture is shrunk here to a
    // JPEG at most 2048 pixels a side (which leaves its metadata behind, as the phone does) and small enough for what
    // the session takes; any other file goes as it is, within the session's limits. `pics` holds both.
    const attach = form.querySelector(".composer-attach");
    const picker = form.querySelector(".composer-file");
    const picList = form.querySelector(".composer-pics");
    const most = Number(form.dataset.picsMax || 0);
    const picBytes = Number(form.dataset.picBytes || 0);
    const mostFiles = Number(form.dataset.filesMax || 0);
    const fileBytes = Number(form.dataset.fileBytes || 0);
    const allBytes = Number(form.dataset.allBytes || 0);
    let pics = [];
    const count = (kind) => pics.filter((p) => p.kind === kind).length;
    const size = (n) => (n >= 1 << 20 ? `${(n / (1 << 20)).toFixed(1)} MB` : `${Math.max(1, Math.round(n / 1024))} KB`);
    const drawPics = () => {
      picList.replaceChildren(...pics.map((p, i) => {
        const li = document.createElement("li");
        const what = p.kind === "file" ? `file ${p.name}` : `picture ${i + 1}`;
        if (p.kind === "file") {
          li.className = "composer-pic composer-doc";
          const name = document.createElement("span");
          name.className = "composer-doc-name";
          name.textContent = p.name;
          const bytes = document.createElement("span");
          bytes.className = "composer-doc-size";
          bytes.textContent = size(p.bytes);
          li.append(name, bytes);
        } else {
          li.className = "composer-pic";
          const img = document.createElement("img");
          img.src = p.url;
          img.alt = `Picture ${i + 1} to send`;
          li.append(img);
        }
        const x = document.createElement("button");
        x.type = "button";
        x.className = "composer-pic-remove";
        x.setAttribute("aria-label", `Remove ${what}`);
        x.textContent = "×";
        x.addEventListener("click", () => {
          if (p.url) URL.revokeObjectURL(p.url);
          pics = pics.filter((q) => q !== p);
          drawPics();
          box.focus();
        });
        li.append(x);
        return li;
      }));
      picList.hidden = pics.length === 0;
      box.required = pics.length === 0;
      if (attach) attach.disabled = count("picture") >= most && count("file") >= mostFiles;
    };
    const asJpeg = (canvas, q) => new Promise((done) => canvas.toBlob(done, "image/jpeg", q));
    const base64 = (blob) => new Promise((done, fail) => {
      const r = new FileReader();
      r.onload = () => done(String(r.result).split(",")[1] || "");
      r.onerror = fail;
      r.readAsDataURL(blob);
    });
    const shrink = async (file, limit = picBytes) => {
      const bitmap = await createImageBitmap(file, { imageOrientation: "from-image" });
      let side = Math.min(1, 2048 / Math.max(bitmap.width, bitmap.height));
      let blob = null;
      for (let round = 0; round < 4 && !(blob && blob.size <= limit); round++) {
        const canvas = document.createElement("canvas");
        canvas.width = Math.max(1, Math.round(bitmap.width * side));
        canvas.height = Math.max(1, Math.round(bitmap.height * side));
        const g = canvas.getContext("2d");
        g.fillStyle = "#fff"; // a transparent picture's background, which JPEG can't keep
        g.fillRect(0, 0, canvas.width, canvas.height);
        g.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
        for (const q of [0.85, 0.7, 0.55]) {
          blob = await asJpeg(canvas, q);
          if (blob && blob.size <= limit) break;
        }
        side *= 0.7;
      }
      bitmap.close();
      if (!blob || blob.size > limit) throw new Error("too big");
      return { kind: "picture", data: await base64(blob), bytes: blob.size, url: URL.createObjectURL(blob) };
    };
    const isPicture = (f) => /^image\/(png|jpeg|gif|webp|heic|heif|avif|bmp)$/.test(f.type);
    const addPics = async (files) => {
      for (const f of files) {
        const asPicture = most > 0 && isPicture(f);
        try {
          if (asPicture) {
            if (count("picture") >= most) { tell(false, `At most ${most} ${most === 1 ? "picture" : "pictures"} with one message.`); continue; }
            const p = await shrink(f).catch(() => { throw new Error("That picture couldn't be read here: try a PNG or JPEG."); });
            pics.push(p);
          } else {
            if (mostFiles === 0) { tell(false, "This session takes pictures, not other files."); continue; }
            if (count("file") >= mostFiles) { tell(false, `At most ${mostFiles} ${mostFiles === 1 ? "file" : "files"} with one message.`); continue; }
            if (f.size > fileBytes && !isPicture(f)) { tell(false, `${f.name} is too big: at most ${size(fileBytes)} a file.`); continue; }
            if (isPicture(f)) {
              // A picture to a session that takes files only: shrunk all the same, so its metadata stays behind.
              const p = await shrink(f, fileBytes).catch(() => { throw new Error("That picture couldn't be read here."); });
              pics.push({ kind: "file", name: `${(f.name || "picture").replace(/\.[^.]*$/, "")}.jpg`, data: p.data, bytes: p.bytes, url: p.url });
            } else {
              pics.push({ kind: "file", name: f.name || "file", data: await base64(f), bytes: f.size });
            }
          }
          const total = pics.reduce((n, p) => n + p.bytes, 0);
          if (allBytes && total > allBytes) {
            const p = pics.pop();
            if (p.url) URL.revokeObjectURL(p.url);
            tell(false, `Those come to over ${size(allBytes)} together: send some in another message.`);
          }
        } catch (e) {
          tell(false, e.message || "That file couldn't be read here.");
        }
        drawPics();
      }
    };
    const takes = (f) => (most > 0 && isPicture(f)) || mostFiles > 0;
    const filesIn = (list) => [...(list || [])].filter(takes);
    if (attach && (most > 0 || mostFiles > 0)) {
      attach.hidden = false;
      attach.addEventListener("click", () => picker.click());
      picker.addEventListener("change", () => { addPics([...picker.files]); picker.value = ""; });
      box.addEventListener("paste", (e) => {
        const files = filesIn(e.clipboardData && e.clipboardData.files);
        if (files.length) { e.preventDefault(); addPics(files); }
      });
      const zone = form.querySelector(".composer-box");
      form.addEventListener("dragover", (e) => {
        if (![...e.dataTransfer.types].includes("Files")) return;
        e.preventDefault();
        zone.classList.add("is-dropping");
      });
      form.addEventListener("dragleave", (e) => { if (!form.contains(e.relatedTarget)) zone.classList.remove("is-dropping"); });
      form.addEventListener("drop", (e) => {
        zone.classList.remove("is-dropping");
        const files = filesIn(e.dataTransfer.files);
        if (files.length) { e.preventDefault(); addPics(files); }
      });
    }
    box.addEventListener("keydown", (e) => {
      if (e.key === "Enter" && !e.shiftKey && !e.isComposing) { e.preventDefault(); form.requestSubmit(send); }
    });
    // The form's own submit, delegated: the queue's Send now is a form of its own, replaced by the live updates.
    document.addEventListener("submit", async (e) => {
      const f = e.target;
      if (f !== form && !f.closest("#chat-queue")) return;
      e.preventDefault();
      const btn = e.submitter || send;
      const action = btn.getAttribute("formaction") || f.getAttribute("action");
      const saying = btn === send;
      const text = box.value;
      const sending = saying ? pics : [];
      if (saying && !text.trim() && !sending.length) return;
      const messageId = saying ? retryId || crypto.randomUUID() : null;
      let body = new URLSearchParams({ csrf: form.elements.csrf.value });
      const headers = { Accept: "application/json" };
      if (saying) { body.set("text", text); body.set("messageId", messageId); }
      if (sending.length) {
        const images = sending.filter((p) => p.kind === "picture").map((p) => ({ mediaType: "image/jpeg", data: p.data }));
        const files = sending.filter((p) => p.kind === "file").map((p) => ({ name: p.name, data: p.data }));
        body = JSON.stringify({ csrf: form.elements.csrf.value, text, messageId, images, files });
        headers["Content-Type"] = "application/json";
        pics = [];
        drawPics();
      }
      btn.disabled = true;
      let pending = null;
      if (saying) {
        pending = document.createElement("li");
        pending.className = "msg msg-user is-pending";
        pending.dataset.sent = String(Date.now());
        const bubble = document.createElement("div");
        bubble.className = "bubble";
        const md = document.createElement("div");
        md.className = "md md-plain";
        md.textContent = text;
        if (text.trim()) bubble.append(md);
        if (sending.length) {
          const strip = document.createElement("div");
          strip.className = "msg-pics";
          for (const p of sending) {
            if (p.kind === "file") {
              const doc = document.createElement("span");
              doc.className = "msg-doc";
              doc.textContent = p.name;
              strip.append(doc);
              continue;
            }
            const img = document.createElement("img");
            img.src = p.url;
            img.alt = "";
            strip.append(img);
          }
          bubble.append(strip);
        }
        const meta = document.createElement("p");
        meta.className = "msg-meta";
        const state = document.createElement("span");
        state.className = "msg-pending-state";
        state.textContent = "Sending…";
        meta.append(state);
        pending.append(bubble, meta);
        pendingList().append(pending);
        box.value = "";
        grow();
        save();
        toBottom();
      }
      try {
        const res = await fetch(action, { method: "POST", body, credentials: "same-origin", headers });
        if (res.redirected || res.status === 401) { location.reload(); return; }
        const data = await res.json().catch(() => ({ ok: false, words: "That didn't go through: reload the page and try again." }));
        // A message that went in says so beside itself; everything else (queued, Stop, a refusal) under the box.
        const besideIt = pending && data.ok && !(data.words || "").startsWith("Queued");
        if (besideIt) note.textContent = "";
        else tell(Boolean(data.ok), data.words || "");
        if (pending) {
          if (!besideIt) pending.remove();
          else pending.querySelector(".msg-pending-state").textContent = data.words;
          if (!data.ok && !box.value) { box.value = text; grow(); save(); }
        }
        // Pictures that didn't go come back to the box; ones that went are let go once the transcript has them.
        if (!data.ok && sending.length) { pics = sending.concat(pics); drawPics(); }
        retryId = saying && data.retry ? messageId : null;
        if (data.ok) { clearTimeout(timer); timer = null; tick(); }
      } catch {
        tell(false, "That didn't go through: check your connection and try again.");
        if (pending) pending.remove();
        if (saying && !box.value) { box.value = text; grow(); save(); }
        if (sending.length) { pics = sending.concat(pics); drawPics(); }
        if (saying) retryId = messageId;
      } finally {
        btn.disabled = false;
        if (saying) box.focus();
      }
    });
  }

  // A prompt's card answers as the person (sc-9814, stage 3). The clicked option goes with the form's fields; the
  // answer's words, or the control plane's refusal, show on the card, and the next update takes the card away.
  document.addEventListener("submit", async (e) => {
    const f = e.target;
    if (!f.matches("#chat-prompt form")) return;
    e.preventDefault();
    if (f.classList.contains("is-sending")) return;
    const card = f.closest("#chat-prompt");
    const say = card.querySelector(".prompt-note");
    const body = new URLSearchParams(new FormData(f, e.submitter));
    f.classList.add("is-sending");
    const buttons = [...f.querySelectorAll("button")];
    buttons.forEach((b) => { b.disabled = true; });
    const show = (ok, words) => {
      say.textContent = words;
      say.classList.toggle("is-bad", !ok);
      say.scrollIntoView({ block: "nearest" });
    };
    show(true, "Sending…");
    let ok = false;
    try {
      const res = await fetch(f.getAttribute("action"), { method: "POST", body, credentials: "same-origin", headers: { Accept: "application/json" } });
      if (res.redirected || res.status === 401) { location.reload(); return; }
      const data = await res.json().catch(() => ({ ok: false, words: "That didn't go through: reload the page and try again." }));
      ok = Boolean(data.ok);
      // Gone is the answer that it went (Nathan, 7 Dec: no "Sent." first); only a refusal is said.
      if (!ok) show(false, data.words || "That didn't go through: try again.");
    } catch {
      show(false, "That didn't go through: check your connection and try again.");
    } finally {
      if (ok) {
        // Answered: the card stays as it is, without its buttons, until the session shows another prompt or none.
        answered = card.dataset.prompt;
        f.classList.remove("is-sending");
        [...f.elements].forEach((el) => { el.disabled = true; });
        clearTimeout(timer); timer = null; tick();
      } else {
        f.classList.remove("is-sending");
        buttons.forEach((b) => { b.disabled = false; });
      }
    }
  });

  // An agent's picture opens to its full width, and back.
  chat.addEventListener("click", (e) => {
    const b = e.target.closest(".chat-image-open");
    if (!b) return;
    const f = b.closest(".chat-image");
    const on = f.classList.toggle("is-full");
    b.setAttribute("aria-label", on ? "Show smaller" : "Show full size");
  });

  // Older messages: the Earlier link loads them in place (it still works as a link without script).
  const earlier = chat.querySelector(".chat-older");
  let loading = false;
  async function loadOlder() {
    if (loading || !earlier || offset <= 0) return;
    loading = true;
    earlier.classList.add("is-loading");
    try {
      const data = await fetchJson(`before=${offset}&epoch=${encodeURIComponent(epoch)}`);
      const before = page.scrollHeight;
      rows.prepend(nodes(data.html));
      window.scrollBy(0, page.scrollHeight - before);
      offset = Number(data.offset || 0);
      if (offset <= 0) {
        earlier.className = "chat-start";
        earlier.textContent = "The start of the conversation.";
      }
    } catch {
      // The link still works.
    } finally {
      earlier.classList.remove("is-loading");
      loading = false;
    }
  }
  if (earlier) {
    earlier.addEventListener("click", (e) => { if (e.target.closest("a")) { e.preventDefault(); loadOlder(); } });
  }

  localTimes(chat);
  tail = null;
  // Opens at the newest message, unless the page was opened at a part of it (#share). Details, open or not, stays in
  // the page's head, which stays at the top.
  if (!location.hash) {
    toBottom();
    stuck = true;
  }
  if (earlier && "IntersectionObserver" in window) {
    // Only once the page has settled at the bottom, so opening it doesn't read the whole history.
    setTimeout(() => new IntersectionObserver((es) => { if (es.some((x) => x.isIntersecting)) loadOlder(); }, { rootMargin: "200px 0px 0px 0px" }).observe(earlier), 600);
  }
  schedule();
})();

// Signing out forgets the drafts this browser kept for unsent messages, so the next person here never sees them.
document.addEventListener("submit", (e) => {
  if (!e.target.matches('form[action="/_/logout"]')) return;
  try {
    Object.keys(localStorage).filter((k) => k.startsWith("fleetlayer-draft:")).forEach((k) => localStorage.removeItem(k));
  } catch { /* private mode */ }
});

// Questions (sc-10503): a card agents' questions are answered on, on the Questions page and a session's page, and the
// prompt cards on the Questions page. Send waits until every question has an answer; words written for a single
// choice replace the option ticked, and ticking an option clears them, so what's sent is what's shown. The answer's
// words, or why it wasn't taken, show on the card; the live view then moves it to "Answered recently".
(() => {
  const ready = (f) => {
    const send = f.querySelector(".prompt-send button");
    if (!send || f.classList.contains("is-sending")) return;
    send.disabled = ![...f.querySelectorAll("fieldset[data-q]")].every(
      (q) => q.querySelector("input:checked") || [...q.querySelectorAll("textarea")].some((t) => t.value.trim()),
    );
  };
  const all = () => document.querySelectorAll("form.q-answer").forEach(ready);
  all();
  new MutationObserver(all).observe(document.body, { childList: true, subtree: true });

  const touched = (e) => {
    const f = e.target.closest("form");
    const keep = e.target.closest("[data-keep]");
    if (!f || !keep) return;
    keep.dataset.dirty = "1";
    const q = e.target.closest("fieldset[data-q]");
    if (q && f.matches("form.q-answer")) {
      if (e.target.matches("textarea") && e.target.value.trim()) {
        q.querySelectorAll('input[type="radio"]').forEach((r) => { r.checked = false; });
      } else if (e.target.matches('input[type="radio"]') && e.target.checked) {
        q.querySelectorAll("textarea").forEach((t) => { t.value = ""; });
      }
      ready(f);
    }
  };
  document.addEventListener("input", touched);
  document.addEventListener("change", touched);
  // Cmd+Enter (Ctrl+Enter off a Mac) sends the answer being typed (Nathan, 7 Dec); plain Enter stays a new line.
  document.addEventListener("keydown", (e) => {
    if (e.key !== "Enter" || !(e.metaKey || e.ctrlKey) || e.isComposing) return;
    const f = e.target.closest?.("form.q-answer, .q-item .chat-prompt form");
    if (!f) return;
    e.preventDefault();
    const send = f.querySelector('button[type="submit"]:not([disabled])');
    if (send) f.requestSubmit(send);
  });

  document.addEventListener("submit", async (e) => {
    const f = e.target;
    if (!f.matches("form.q-answer, .q-item .chat-prompt form")) return;
    e.preventDefault();
    if (f.classList.contains("is-sending")) return;
    const card = f.closest(".chat-prompt");
    const keep = f.closest("[data-keep]");
    const say = card.querySelector(".prompt-note");
    const body = new URLSearchParams(new FormData(f, e.submitter));
    const show = (ok, words) => {
      say.textContent = words;
      say.classList.toggle("is-bad", !ok);
    };
    f.classList.add("is-sending");
    const controls = [...f.elements];
    controls.forEach((el) => { el.disabled = true; });
    // A spinner on the button the person pressed, not a line of text under the card (Nathan, 7 Dec).
    const pressed = e.submitter || f.querySelector('button[type="submit"]');
    pressed?.classList.add("is-busy");
    show(true, "");
    let ok = false;
    try {
      const res = await fetch(f.getAttribute("action"), { method: "POST", body, credentials: "same-origin", headers: { Accept: "application/json" } });
      if (res.redirected || res.status === 401) { location.reload(); return; }
      const data = await res.json().catch(() => ({ ok: false, words: "That didn't go through: reload the page and try again." }));
      ok = Boolean(data.ok);
      // Gone is the answer that it went (Nathan, 7 Dec: no "Sent." first); only a refusal is said.
      if (!ok) show(false, data.words || "That didn't go through: try again.");
    } catch {
      show(false, "That didn't go through: check your connection and try again.");
    } finally {
      f.classList.remove("is-sending");
      pressed?.classList.remove("is-busy");
      if (ok) {
        // Answered: it goes at once (Nathan, 7 Dec: it used to sit there until the next live update), and the counts
        // that named it go down; the live view then puts it under "Answered recently".
        if (keep) delete keep.dataset.dirty;
        const gone = f.closest(".q-item") || card;
        gone.remove();
        document.querySelectorAll("#q-waiting .count").forEach((c) => {
          const n = Number(c.textContent) - 1;
          if (n > 0) c.textContent = String(n);
          else c.remove();
        });
        const left = document.querySelector("[data-questions]");
        if (left) setCounts({ questions: Math.max(0, Number(left.textContent || 0) - 1) });
      } else {
        controls.forEach((el) => { el.disabled = false; });
        if (pressed && pressed.textContent.trim() === "Send") pressed.textContent = "Send again";
        ready(f);
      }
    }
  });
})();
