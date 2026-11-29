// fleetlayer-pages: live updates (server-sent events) and the image lightbox. The page works without it.
"use strict";

(() => {
  const content = () => document.getElementById("content");

  // ---------------------------------------------------------------- galleries of phone screenshots

  function markTall(root) {
    for (const g of root.querySelectorAll(".gallery")) {
      const imgs = [...g.querySelectorAll("img")];
      const check = () => {
        const sized = imgs.filter((i) => i.naturalWidth > 0);
        if (sized.length < imgs.length) return;
        const tall = sized.filter((i) => i.naturalHeight > i.naturalWidth * 1.4).length;
        g.classList.toggle("tall", tall * 2 > sized.length);
      };
      imgs.forEach((i) => (i.complete ? null : i.addEventListener("load", check, { once: true })));
      check();
    }
  }

  // ---------------------------------------------------------------- lightbox

  const box = document.getElementById("lightbox");
  let items = [];
  let at = 0;

  function el(tag, cls, text) {
    const e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text) e.textContent = text;
    return e;
  }

  function buildBox() {
    box.replaceChildren();
    const bar = el("div", "lb-bar");
    const count = el("span", "lb-count");
    const close = el("button", "lb-btn lb-close", "✕");
    close.type = "button";
    close.setAttribute("aria-label", "Close");
    close.addEventListener("click", () => box.close());
    bar.append(count, close);
    const stage = el("div", "lb-stage");
    const img = el("img");
    img.alt = "";
    const prev = el("button", "lb-btn lb-prev", "‹");
    prev.type = "button";
    prev.setAttribute("aria-label", "Previous image");
    prev.addEventListener("click", () => show(at - 1));
    const next = el("button", "lb-btn lb-next", "›");
    next.type = "button";
    next.setAttribute("aria-label", "Next image");
    next.addEventListener("click", () => show(at + 1));
    stage.append(img, prev, next);
    stage.addEventListener("click", (e) => { if (e.target === stage) box.close(); });
    let x0 = null;
    stage.addEventListener("touchstart", (e) => { x0 = e.touches[0].clientX; }, { passive: true });
    stage.addEventListener("touchend", (e) => {
      if (x0 === null) return;
      const dx = e.changedTouches[0].clientX - x0;
      if (Math.abs(dx) > 48) show(at + (dx < 0 ? 1 : -1));
      x0 = null;
    });
    const caption = el("p", "lb-caption");
    box.append(bar, stage, caption);
    return { count, img, prev, next, caption };
  }

  let parts = null;

  function show(i) {
    if (i < 0 || i >= items.length) return;
    at = i;
    const a = items[i];
    const img = a.querySelector("img");
    parts.img.src = a.getAttribute("href");
    parts.img.alt = img ? img.alt : "";
    parts.caption.textContent = img ? img.alt : "";
    parts.caption.hidden = !parts.caption.textContent;
    parts.count.textContent = items.length > 1 ? `${i + 1} of ${items.length}` : "";
    parts.prev.disabled = i === 0;
    parts.next.disabled = i === items.length - 1;
    parts.prev.hidden = parts.next.hidden = items.length < 2;
  }

  if (box && typeof box.showModal === "function") {
    parts = buildBox();
    document.addEventListener("click", (e) => {
      const a = e.target.closest("a.lb");
      if (!a || e.metaKey || e.ctrlKey || e.shiftKey || e.button !== 0) return;
      e.preventDefault();
      items = [...document.querySelectorAll("#content a.lb")];
      if (!box.open) box.showModal();
      show(items.indexOf(a));
    });
    box.addEventListener("keydown", (e) => {
      if (e.key === "ArrowLeft") show(at - 1);
      else if (e.key === "ArrowRight") show(at + 1);
    });
  }

  // ---------------------------------------------------------------- live

  const live = document.body.dataset.live;
  const badge = document.getElementById("live");
  const setState = (s, title) => {
    if (!badge) return;
    badge.dataset.state = s;
    if (title) badge.title = title;
  };

  async function refresh() {
    const res = await fetch(`${location.pathname}?fragment=1`, { credentials: "same-origin", cache: "no-store" });
    if (res.status === 404) {
      setState("off", "This page was removed");
      return;
    }
    if (!res.ok) return;
    const html = await res.text();
    const c = content();
    if (!c) return;
    const frame = c.querySelector("iframe.mock-frame");
    if (frame) {
      // A mock-up: keep the frame (and its scroll), refresh the header, reload the frame. The new frame URL carries
      // the folder's version (index.html?v=…), so the frame opens as a new document and fetches its images again
      // instead of showing the ones it already has under the same names.
      const tmp = document.createElement("div");
      tmp.innerHTML = html;
      const head = tmp.querySelector(".doc-head");
      const problems = tmp.querySelector("#problems");
      c.querySelector(".doc-head")?.replaceWith(head);
      c.querySelector("#problems")?.remove();
      if (problems) head.after(problems);
      const src = tmp.querySelector("iframe.mock-frame")?.getAttribute("src");
      if (src && src !== frame.getAttribute("src")) {
        let x = 0;
        let y = 0;
        try { x = frame.contentWindow.scrollX; y = frame.contentWindow.scrollY; } catch (_) { /* not readable */ }
        frame.addEventListener("load", () => {
          try { frame.contentWindow.scrollTo(x, y); } catch (_) { /* not readable */ }
        }, { once: true });
        frame.setAttribute("src", src);
      } else {
        frame.contentWindow?.location.reload();
      }
    } else {
      const y = window.scrollY;
      c.innerHTML = html;
      window.scrollTo(0, y);
      markTall(c);
    }
    const t = c.querySelector("h1");
    if (t && !document.title.startsWith(t.textContent)) {
      document.title = `${t.textContent} · Pages`;
      const here = document.querySelector(".crumb-here");
      if (here && location.pathname.split("/").filter(Boolean).length === 2) here.textContent = t.textContent;
    }
    setState("updated", "Updated just now");
    setTimeout(() => setState("on", "Updates as the files change"), 1500);
  }

  if (live && typeof EventSource === "function") {
    let es;
    let backoff = 1000;
    const connect = () => {
      es = new EventSource(`/_/events?path=${encodeURIComponent(live)}`);
      es.addEventListener("ready", () => { backoff = 1000; setState("on", "Updates as the files change"); });
      es.addEventListener("change", () => { refresh().catch(() => {}); });
      es.onerror = () => {
        setState("off", "Reconnecting…");
        es.close();
        setTimeout(connect, backoff);
        backoff = Math.min(backoff * 2, 30000);
      };
    };
    connect();
  }

  markTall(document);

  // ---------------------------------------------------------------- chat with the page's agent

  const chatPage = document.body.dataset.chat;
  if (chatPage) startChat(chatPage);

  function startChat(page) {
    const session = document.body.dataset.chatSession;
    const token = document.body.dataset.chatToken;
    const me = document.body.dataset.chatMe;
    const quotes = document.body.dataset.chatQuotes === "1";
    const api = `/_/chat/${page.split("/").map(encodeURIComponent).join("/")}`;
    let state = { status: "gone", messages: [], canResume: false };
    let seenAgent = -1;
    let pendingQuote = null;
    let starting = false;

    const icon = (name) => {
      const paths = {
        chat: '<path d="M21 12a8 8 0 0 1-11.6 7.1L4 20l1-4.6A8 8 0 1 1 21 12Z"/>',
        x: '<path d="M6 6l12 12M18 6 6 18"/>',
        send: '<path d="M12 19V5M5 12l7-7 7 7"/>',
      };
      return `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${paths[name]}</svg>`;
    };

    // The header button.
    const toggle = el("button", "btn btn-ghost btn-sm chat-toggle");
    toggle.type = "button";
    toggle.setAttribute("aria-pressed", "false");
    toggle.setAttribute("aria-label", `Chat with ${session}`);
    toggle.innerHTML = `${icon("chat")}<span class="live-label">Chat</span><span class="unread" hidden></span>`;
    const end = document.querySelector(".appbar-end");
    end?.insertBefore(toggle, end.querySelector("form"));
    const unread = toggle.querySelector(".unread");

    // The sidebar.
    const side = el("aside", "chat");
    side.setAttribute("aria-label", `Chat with ${session}`);
    side.innerHTML = `
      <div class="chat-head"><div class="chat-who"><b></b><span class="status" data-s="gone"><span class="status-dot"></span><span class="status-label"></span></span></div>
      <button class="btn btn-ghost icon-btn chat-close" type="button" aria-label="Close the chat">${icon("x")}</button></div>
      <div class="msgs" aria-live="polite"></div>
      <form class="composer"><div class="quoted-panel" hidden><span class="ql"><b>Quoted text:</b> <span class="qtext"></span></span><button class="x" type="button" aria-label="Remove the quote">${icon("x")}</button></div>
      <p class="composer-error" role="alert" hidden></p>
      <div class="composer-row"><textarea class="box" rows="1" maxlength="4000"></textarea><button class="btn btn-primary send" type="submit" aria-label="Send">${icon("send")}</button></div></form>`;
    document.body.append(side);
    side.querySelector(".chat-who b").textContent = session;
    const msgs = side.querySelector(".msgs");
    const box = side.querySelector(".box");
    const panel = side.querySelector(".quoted-panel");
    const errorLine = side.querySelector(".composer-error");
    const statusEl = side.querySelector(".status");

    const isOpen = () => document.body.classList.contains("chat-open");
    function openChat(focus) {
      document.body.classList.add("chat-open");
      toggle.setAttribute("aria-pressed", "true");
      unread.hidden = true;
      seenAgent = agentCount();
      msgs.scrollTop = msgs.scrollHeight;
      if (focus) box.focus();
      try { sessionStorage.setItem(`chat:${page}`, "open"); } catch (_) { /* private mode */ }
    }
    function closeChat() {
      document.body.classList.remove("chat-open");
      toggle.setAttribute("aria-pressed", "false");
      try { sessionStorage.removeItem(`chat:${page}`); } catch (_) { /* private mode */ }
    }
    toggle.addEventListener("click", () => (isOpen() ? closeChat() : openChat(true)));
    side.querySelector(".chat-close").addEventListener("click", closeChat);

    const agentCount = () => state.messages.filter((m) => !m.state).length;

    function when(iso) {
      if (!iso) return "";
      const d = new Date(iso);
      if (Number.isNaN(d.getTime())) return "";
      const time = d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
      const day = (x) => new Date(x.getFullYear(), x.getMonth(), x.getDate()).getTime();
      const diff = Math.round((day(new Date()) - day(d)) / 86400000);
      if (diff === 0) return `today at ${time}`;
      if (diff === 1) return `yesterday at ${time}`;
      return `on ${d.toLocaleDateString([], { day: "numeric", month: "short" })} at ${time}`;
    }

    function setStatus() {
      const s = state.status;
      const label = starting && s === "gone" ? "Starting…"
        : s === "working" ? "Working"
        : s === "blocked" ? "Needs you in its terminal"
        : s === "gone" ? "Offline"
        : starting && s === "unknown" ? "Starting…"
        : "Idle";
      statusEl.dataset.s = starting && (s === "gone" || s === "unknown") ? "working" : s;
      statusEl.querySelector(".status-label").textContent = label;
      box.placeholder = s === "gone" ? (state.canResume ? "Sends once it's resumed" : "Sends once it's running again") : `Message ${session}`;
    }

    function quoteEl(q) {
      const d = el("div", "quote");
      d.append(el("span", "qt", q.text));
      if (q.heading) d.append(el("span", "quote-where", `Under “${q.heading}”`));
      return d;
    }

    function render() {
      setStatus();
      const atBottom = msgs.scrollHeight - msgs.scrollTop - msgs.clientHeight < 40;
      msgs.replaceChildren();
      let lastDay = "";
      for (const m of state.messages) {
        const d = new Date(m.at);
        const dayKey = d.toDateString();
        if (dayKey !== lastDay) {
          lastDay = dayKey;
          const w = when(m.at).split(" at ")[0];
          msgs.append(el("span", "day-sep", w ? w[0].toUpperCase() + w.slice(1).replace(/^On /, "") : ""));
        }
        const person = !!m.state;
        const box_ = el("div", `msg ${person ? "mine" : "agent"}`);
        const meta = el("div", "msg-meta");
        meta.append(el("b", "", person ? (m.from === me ? "You" : m.from.replace(/^person:/, "")) : m.from));
        meta.append(el("span", "", d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })));
        if (m.otherAgent) meta.append(el("span", "msg-other", "not this page's agent"));
        if (m.outside) meta.append(el("span", "msg-other", "outside data"));
        box_.append(meta);
        if (m.quote) box_.append(quoteEl(m.quote));
        const bubble = el("div", "bubble");
        if (person) bubble.textContent = m.text;
        else bubble.innerHTML = m.html || "";
        box_.append(bubble);
        if (m.state === "waiting") box_.append(el("span", "msg-state wait", "Sends when it's idle"));
        if (m.state === "failed") box_.append(el("span", "msg-state fail", `Not sent: ${m.error || "refused"}`));
        msgs.append(box_);
      }
      if (state.status === "gone") {
        const card = el("div", "offline-card");
        const stopped = state.since ? `Stopped ${when(state.since)}.` : "Not running.";
        if (state.canResume) {
          card.append(el("p", "", `${stopped} Resume picks up this conversation where it left off.`));
          const b = el("button", "btn btn-primary btn-sm", starting ? "Starting…" : "Resume");
          b.type = "button";
          b.disabled = starting;
          b.addEventListener("click", resume);
          card.append(b);
        } else {
          card.append(el("p", "", `${stopped} Its session ID isn't known, so it can't be resumed from here.`));
        }
        msgs.append(card);
      }
      if (atBottom || isOpen()) msgs.scrollTop = msgs.scrollHeight;
      if (!isOpen() && seenAgent >= 0 && agentCount() > seenAgent) unread.hidden = false;
      if (isOpen()) seenAgent = agentCount();
    }

    async function load() {
      const res = await fetch(api, { credentials: "same-origin", cache: "no-store" });
      if (!res.ok) return;
      state = await res.json();
      if (state.status !== "gone" && state.status !== "unknown") starting = false;
      if (seenAgent < 0) seenAgent = agentCount();
      render();
    }

    async function post(path, body) {
      const res = await fetch(path, {
        method: "POST",
        credentials: "same-origin",
        headers: { "Content-Type": "application/json", "X-Pages-Chat": token },
        body: JSON.stringify(body),
      });
      let v = {};
      try { v = await res.json(); } catch (_) { /* empty */ }
      if (!res.ok) throw new Error(v.error || `Couldn't send it (${res.status})`);
      return v;
    }

    async function send(text, quote) {
      errorLine.hidden = true;
      const v = await post(api, { text, quote: quote || undefined });
      state.messages.push(v.message);
      render();
    }

    async function resume() {
      starting = true;
      render();
      try {
        await post(`${api}/resume`, {});
      } catch (e) {
        starting = false;
        errorLine.textContent = e.message;
        errorLine.hidden = false;
        render();
      }
    }

    // The bottom input: Return sends, Shift+Return is a new line.
    const form = side.querySelector(".composer");
    const grow = (t) => { t.style.height = "auto"; t.style.height = `${Math.min(t.scrollHeight, 128)}px`; };
    box.addEventListener("input", () => grow(box));
    box.addEventListener("keydown", (e) => {
      if (e.key === "Enter" && !e.shiftKey && !e.isComposing) { e.preventDefault(); form.requestSubmit(); }
    });
    form.addEventListener("submit", async (e) => {
      e.preventDefault();
      const text = box.value.trim();
      if (!text) return;
      try {
        await send(text, pendingQuote);
        box.value = "";
        grow(box);
        setQuote(null);
      } catch (err) {
        errorLine.textContent = err.message;
        errorLine.hidden = false;
      }
    });
    panel.querySelector(".x").addEventListener("click", () => setQuote(null));

    function setQuote(q) {
      pendingQuote = q;
      panel.hidden = !q;
      if (q) panel.querySelector(".qtext").textContent = q.text;
    }

    // ------------------------------------------------ selecting text

    let pill = null;
    let inline = null;
    const touch = window.matchMedia("(pointer: coarse)").matches;

    function selected() {
      if (!quotes) return null;
      const sel = window.getSelection();
      if (!sel || sel.isCollapsed || sel.rangeCount === 0) return null;
      const range = sel.getRangeAt(0);
      const prose = document.querySelector("#content .prose");
      if (!prose || !prose.contains(range.commonAncestorContainer)) return null;
      const startNode = range.startContainer.nodeType === 1 ? range.startContainer : range.startContainer.parentElement;
      const block = startNode?.closest("[data-src]");
      if (!block || !prose.contains(block)) return null;
      const text = sel.toString().trim();
      if (!text || text.length > 4000) return null;
      let offset = 0;
      try {
        const before = document.createRange();
        before.setStart(block, 0);
        before.setEnd(range.startContainer, range.startOffset);
        offset = before.toString().length;
      } catch (_) { /* outside the block */ }
      return { src: block.dataset.src, text, offset, range };
    }

    function hidePill() { pill?.remove(); pill = null; }
    function hideInline() {
      inline?.remove();
      inline = null;
      document.querySelectorAll("mark.q").forEach((m) => m.replaceWith(...m.childNodes));
    }

    function showPill(q) {
      hidePill();
      pill = el("button", "sel-pill");
      pill.type = "button";
      pill.innerHTML = `${icon("chat")}<span>Chat about this</span>`;
      if (touch || window.innerWidth < 600) {
        pill.classList.add("bottom");
      } else {
        const r = q.range.getClientRects()[0] || q.range.getBoundingClientRect();
        const all = q.range.getBoundingClientRect();
        pill.style.left = `${window.scrollX + all.left + all.width / 2}px`;
        pill.style.top = `${window.scrollY + r.top}px`;
      }
      pill.addEventListener("mousedown", (e) => e.preventDefault());
      pill.addEventListener("click", () => { hidePill(); openInline(q); });
      document.body.append(pill);
    }

    function openInline(q) {
      hideInline();
      const quote = { src: q.src, text: q.text, offset: q.offset };
      const rect = q.range.getBoundingClientRect();
      inline = el("form", "inline-composer");
      inline.innerHTML = `<div class="to-line">To <b></b></div><div class="quote"><span class="qt"></span></div>
        <textarea class="box" rows="2" maxlength="4000"></textarea><p class="composer-error" role="alert" hidden></p>
        <div class="hint">Shift+Return for a new line</div>`;
      inline.querySelector(".to-line b").textContent = session;
      inline.querySelector(".qt").textContent = q.text;
      const width = Math.min(416, window.innerWidth - 32);
      inline.style.left = `${Math.max(16, Math.min(window.scrollX + rect.left, window.scrollX + window.innerWidth - 16 - width))}px`;
      inline.style.top = `${window.scrollY + rect.bottom + 8}px`;
      document.body.append(inline);
      try {
        const m = document.createElement("mark");
        m.className = "q";
        q.range.surroundContents(m);
      } catch (_) { /* spans several elements: no mark */ }
      window.getSelection()?.removeAllRanges();
      const t = inline.querySelector("textarea");
      const err = inline.querySelector(".composer-error");
      t.addEventListener("input", () => grow(t));
      t.addEventListener("keydown", (e) => {
        if (e.key === "Escape") { e.preventDefault(); hideInline(); }
        if (e.key === "Enter" && !e.shiftKey && !e.isComposing) { e.preventDefault(); inline.requestSubmit(); }
      });
      inline.addEventListener("submit", async (e) => {
        e.preventDefault();
        const text = t.value.trim();
        if (!text) return;
        try {
          await send(text, quote);
          hideInline();
          openChat(false);
        } catch (er) {
          err.textContent = er.message;
          err.hidden = false;
        }
      });
      t.focus();
    }

    let timer = null;
    document.addEventListener("selectionchange", () => {
      clearTimeout(timer);
      timer = setTimeout(() => {
        const q = selected();
        if (!q) { hidePill(); return; }
        if (isOpen()) {
          hidePill();
          setQuote({ src: q.src, text: q.text, offset: q.offset });
        } else if (!inline) {
          showPill(q);
        }
      }, 180);
    });
    document.addEventListener("mousedown", (e) => {
      if (inline && !inline.contains(e.target)) hideInline();
    });
    document.addEventListener("keydown", (e) => {
      if (e.key === "Escape") { hidePill(); hideInline(); }
    });

    // ------------------------------------------------ live

    if (typeof EventSource === "function") {
      let backoff = 1000;
      const connect = () => {
        const es = new EventSource(`${api}/events`);
        es.addEventListener("ready", () => { backoff = 1000; load().catch(() => {}); });
        es.addEventListener("chat", () => { load().catch(() => {}); });
        es.onerror = () => {
          es.close();
          setTimeout(connect, backoff);
          backoff = Math.min(backoff * 2, 30000);
        };
      };
      connect();
    } else {
      load().catch(() => {});
    }
    try { if (sessionStorage.getItem(`chat:${page}`) === "open") openChat(false); } catch (_) { /* private mode */ }
  }
})();
