// fleetlayer-pages: live updates (server-sent events) and the image lightbox. The page works without it.
"use strict";

(() => {
  const content = () => document.getElementById("content");

  // ---------------------------------------------------------------- what a change did

  // A finished change says what it did at the top of the page, never a silent reload or redirect (sc-12723).
  // `saidAfter` keeps the words for the page a redirect lands on.
  function said(text) {
    const main = document.querySelector("main.wrap");
    if (!main) return;
    main.querySelector(".pages-said")?.remove();
    const d = document.createElement("p");
    d.className = "pages-said";
    d.setAttribute("role", "status");
    d.textContent = text;
    main.prepend(d);
  }
  // A button that asks before it does something that can't be undone: the first press turns it into the question
  // ("Discard changes?"), a second press within a few seconds does it. The page's own control, never the browser's
  // confirm() (sc-12723). Returns whether to go ahead now.
  function armed(button, question) {
    if (button.dataset.armed) {
      clearTimeout(Number(button.dataset.armed));
      delete button.dataset.armed;
      button.textContent = button.dataset.label;
      button.classList.remove("is-armed");
      return true;
    }
    button.dataset.label = button.textContent;
    button.textContent = question;
    button.classList.add("is-armed");
    button.dataset.armed = String(setTimeout(() => {
      delete button.dataset.armed;
      button.textContent = button.dataset.label;
      button.classList.remove("is-armed");
    }, 4000));
    return false;
  }
  function saidAfter(text, href) {
    try { sessionStorage.setItem("pages-said", text); } catch {}
    location.href = href;
  }
  try {
    const left = sessionStorage.getItem("pages-said");
    if (left) { sessionStorage.removeItem("pages-said"); said(left); }
  } catch {}

  // ---------------------------------------------------------------- galleries of phone screenshots

  // A figure's spinner shows until its image has loaded (or failed): pages.css.
  function markLoaded(root) {
    for (const img of root.querySelectorAll("figure a.lb img")) {
      const done = () => img.parentElement.classList.add("loaded");
      if (img.complete) done();
      else {
        img.addEventListener("load", done, { once: true });
        img.addEventListener("error", done, { once: true });
      }
    }
  }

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

  // The page's content as last rendered, serialised by the browser before markTall and markLoaded touch it: a live
  // update swaps only when the new HTML differs, so a folder that merely looks changed reloads nothing.
  let shown = content()?.innerHTML;

  async function refresh() {
    // While the page is being edited, a change on disk is the editor's to show (a banner to merge), not a reload.
    if (document.body.classList.contains("editing")) {
      document.dispatchEvent(new Event("pages:changed"));
      return;
    }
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
        try { x = frame.contentWindow.scrollX; y = frame.contentWindow.scrollY; } catch { /* not readable */ }
        frame.addEventListener("load", () => {
          try { frame.contentWindow.scrollTo(x, y); } catch { /* not readable */ }
        }, { once: true });
        frame.setAttribute("src", src);
      } else {
        frame.contentWindow?.location.reload();
      }
    } else {
      // Swap only when the page's HTML changed: a folder on a network share can look changed when nothing in it did,
      // and every swap reloads the images. Hold the page's height until the new
      // images have loaded, so the reader's place doesn't jump while they're empty (Nathan, 8 Dec 2026, reading on a phone).
      // A template parses without loading the images: only the swapped-in copy loads them.
      const tmp = document.createElement("template");
      tmp.innerHTML = html;
      if (tmp.innerHTML === shown) return;
      shown = tmp.innerHTML;
      const y = window.scrollY;
      c.style.minHeight = `${c.offsetHeight}px`;
      c.replaceChildren(tmp.content);
      window.scrollTo(0, y);
      markTall(c);
      markLoaded(c);
      const pending = [...c.querySelectorAll("img")].filter((i) => !i.complete);
      const release = () => { c.style.minHeight = ""; };
      if (!pending.length) release();
      else {
        Promise.all(pending.map((i) => new Promise((ok) => { i.addEventListener("load", ok, { once: true }); i.addEventListener("error", ok, { once: true }); })))
          .then(release);
        setTimeout(release, 5000);
      }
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
  markLoaded(document);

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
    // The longest message, in characters (code points, as the service counts them): the same in every app.
    const maxText = 10000;
    const nearText = 9000;
    const chars = (t) => [...t].length;
    // Pictures and files to send with the next message: {kind, name, data (base64), bytes, url}.
    let attached = [];
    // A line for the banner that stays until the next edit (a paste that became a file).
    let notice = "";
    // Message ID → this browser's copies of the pictures it sent, for drawing them while the page stays open.
    const shownPictures = new Map();

    const icon = (name) => {
      const paths = {
        chat: '<path d="M21 12a8 8 0 0 1-11.6 7.1L4 20l1-4.6A8 8 0 1 1 21 12Z"/>',
        x: '<path d="M6 6l12 12M18 6 6 18"/>',
        send: '<path d="M12 19V5M5 12l7-7 7 7"/>',
        stop: '<rect x="7" y="7" width="10" height="10" rx="1.5" fill="currentColor"/>',
        clip: '<path d="m20 11.5-7.8 7.8a5 5 0 0 1-7-7l8.4-8.4a3.3 3.3 0 0 1 4.7 4.7l-8.4 8.4a1.7 1.7 0 0 1-2.4-2.4l7.8-7.8"/>',
        file: '<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8Z"/><path d="M14 3v5h5"/>',
        image: '<rect x="3" y="4" width="18" height="16" rx="2"/><circle cx="9" cy="10" r="1.8"/><path d="m21 16-5-5-9 9"/>',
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
      <div class="chat-head"><div class="chat-who status" data-s="gone"><span class="status-dot"></span><b></b><span class="status-label"></span></div>
      <button class="btn btn-ghost icon-btn chat-close" type="button" aria-label="Close the chat">${icon("x")}</button></div>
      <div class="msgs" aria-live="polite"></div>
      <form class="composer"><div class="quoted-panel" hidden><span class="ql"><b>Quoted text:</b> <span class="qtext"></span></span><button class="x" type="button" aria-label="Remove the quote">${icon("x")}</button></div>
      <div class="limit-banner" role="status" hidden><span class="limit-text"></span><button class="btn btn-sm limit-file" type="button" hidden>Send as a file</button></div>
      <ul class="attachments" aria-label="To send with your message" hidden></ul>
      <p class="composer-error" role="alert" hidden></p>
      <div class="composer-row"><button class="btn btn-ghost attach" type="button" aria-label="Attach pictures or files" title="Attach pictures or files" hidden>${icon("clip")}</button><input class="attach-input" type="file" multiple hidden><textarea class="box" rows="1"></textarea><button class="btn stop" type="button" aria-label="Stop" title="Stop" hidden>${icon("stop")}</button><button class="btn btn-primary send" type="submit" aria-label="Send">${icon("send")}</button></div></form>`;
    document.body.append(side);
    side.querySelector(".chat-who b").textContent = session;
    const msgs = side.querySelector(".msgs");
    const box = side.querySelector(".box");
    const panel = side.querySelector(".quoted-panel");
    const errorLine = side.querySelector(".composer-error");
    const statusEl = side.querySelector(".status");
    const stopBtn = side.querySelector(".stop");
    let stopping = false;

    const isOpen = () => document.body.classList.contains("chat-open");

    // On a phone the chat is as tall as what's visible of the page, and sits where that is: iOS Safari shrinks only
    // the visual viewport when the keyboard opens and leaves fixed elements under it (sc-10566). The thread stays at
    // its newest message while the keyboard or the box changes its height, if that's where it was.
    const vv = window.visualViewport;
    // Only the person's own scrolling moves it off the end: a scroll the layout causes (the keyboard, the box growing)
    // mustn't.
    let atEnd = true;
    let touched = 0;
    for (const e of ["touchstart", "wheel", "keydown", "pointerdown"]) {
      msgs.addEventListener(e, () => { touched = Date.now(); }, { passive: true });
    }
    msgs.addEventListener("scroll", () => {
      if (Date.now() - touched < 1500) atEnd = msgs.scrollHeight - msgs.scrollTop - msgs.clientHeight < 40;
    }, { passive: true });
    const toEnd = () => { if (atEnd) msgs.scrollTop = msgs.scrollHeight; };
    new ResizeObserver(toEnd).observe(msgs);
    function fit() {
      if (!vv || !isOpen()) return;
      side.style.setProperty("--chat-h", `${vv.height}px`);
      side.style.setProperty("--chat-top", `${vv.offsetTop}px`);
      toEnd();
    }
    vv?.addEventListener("resize", fit);
    vv?.addEventListener("scroll", fit);

    function openChat(focus) {
      document.body.classList.add("chat-open");
      fit();
      toggle.setAttribute("aria-pressed", "true");
      unread.hidden = true;
      seenAgent = agentCount();
      msgs.scrollTop = msgs.scrollHeight;
      if (focus) box.focus();
      try { sessionStorage.setItem(`chat:${page}`, "open"); } catch { /* private mode */ }
    }
    function closeChat() {
      document.body.classList.remove("chat-open");
      toggle.setAttribute("aria-pressed", "false");
      try { sessionStorage.removeItem(`chat:${page}`); } catch { /* private mode */ }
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
      // Stop is the person's Esc: only while it works.
      stopBtn.hidden = s !== "working";
      stopBtn.disabled = stopping;
      box.placeholder = state.canAsk === false ? "Tag someone with @handle to message them"
        : s === "gone" ? (state.canResume ? "Sends once it's resumed" : "Sends once it's running again") : `Message ${session}`;
    }

    // A review sent from this page (review.js): its file and comments, each moment a link that opens the review there.
    function reviewEl(r, note) {
      const d = el("div", "review-card");
      const n = r.comments.length;
      const round = r.round ? `, round ${r.round}` : "";
      const done = r.comments.filter((c) => c.done).length;
      const title = `Review of ${r.file.split("/").pop()}${round}: ${n} ${n === 1 ? "comment" : "comments"}`;
      d.append(el("span", "review-card-title", done ? `${title}, ${done} done` : title));
      if (note) d.append(el("p", "review-card-note", note));
      const ol = el("ol");
      const time = (ms) => {
        const t = Math.floor(ms / 100);
        const h = Math.floor(t / 36000);
        const mm = Math.floor(t / 600) % 60;
        const ss = String(Math.floor(t / 10) % 60).padStart(2, "0");
        return h ? `${h}:${String(mm).padStart(2, "0")}:${ss}.${t % 10}` : `${mm}:${ss}.${t % 10}`;
      };
      for (const c of r.comments) {
        const li = el("li");
        if (c.at != null) {
          const a = el("a", "", c.end != null ? `${time(c.at)}–${time(c.end)}` : time(c.at));
          const u = new URL(location.href);
          u.searchParams.set("review", r.file);
          u.searchParams.set("t", (c.at / 1000).toFixed(1));
          a.href = u.pathname + u.search;
          a.dataset.reviewFile = r.file;
          a.dataset.reviewAt = String(c.at);
          li.append(a, " ");
        }
        li.append(el("span", "", c.text));
        if (c.done) {
          li.classList.add("is-done");
          li.append(" ", el("span", "review-done-tag", "Done"));
        }
        ol.append(li);
      }
      d.append(ol);
      return d;
    }

    // What a reply marked done in a review: "Marked comments 1 and 3 done in round 2 of cut.mp4".
    function doneEl(d) {
      const n = d.comments;
      const list = n.length === 1 ? `comment ${n[0]}` : `comments ${n.slice(0, -1).join(", ")} and ${n[n.length - 1]}`;
      return el("span", "msg-done", `Marked ${list} done in round ${d.round} of ${d.file.split("/").pop()}`);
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
        if (m.toPeople && m.toPeople.length) meta.append(el("span", "msg-other", `to ${m.toPeople.join(", ")}`));
        if (m.outside) meta.append(el("span", "msg-other", "outside data"));
        box_.append(meta);
        if (m.quote) box_.append(quoteEl(m.quote));
        // A review's note goes in its card, before the comments, as the agent reads it.
        if (m.review) box_.append(reviewEl(m.review, m.text));
        const bubble = el("div", "bubble");
        if (person) bubble.textContent = m.text;
        else bubble.innerHTML = m.html || "";
        if (!person || (m.text && !m.review)) box_.append(bubble);
        if (m.done) box_.append(doneEl(m.done));
        if (m.attachments && m.attachments.length) box_.append(sentAttachments(m));
        if (m.state === "waiting") box_.append(el("span", "msg-state wait", "Waiting to send"));
        if (m.state === "failed") box_.append(el("span", "msg-state fail", `Not sent: ${m.error || "refused"}`));
        if (m.told) box_.append(toldEl(m.told));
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
      if (atBottom || isOpen()) { msgs.scrollTop = msgs.scrollHeight; atEnd = true; }
      if (!isOpen() && seenAgent >= 0 && agentCount() > seenAgent) unread.hidden = false;
      if (isOpen()) seenAgent = agentCount();
    }

    // What became of telling the people a message mentions, with "Share it with …" for someone who can't see the page.
    function toldEl(told) {
      const line = el("div", "msg-told");
      if (!Array.isArray(told)) {
        line.append(el("span", "msg-state fail", `Not told: ${told.error || "the control plane didn't answer"}`));
        return line;
      }
      for (const r of told) {
        const who = r.name || r.handle;
        if (r.told) { line.append(el("span", "msg-state", `Told ${who}`)); continue; }
        line.append(el("span", "msg-state fail", r.reason || `Not told ${who}`));
        if (r.shareOffer && document.body.dataset.share) {
          const b = el("button", "btn btn-sm", `Share it with ${who}`);
          b.type = "button";
          b.addEventListener("click", async () => {
            b.disabled = true;
            try {
              const res = await fetch(`/_/share/${document.body.dataset.share}/people`, {
                method: "POST",
                credentials: "same-origin",
                headers: { "Content-Type": "application/json", "X-Pages-Share": document.body.dataset.shareToken },
                body: JSON.stringify({ with: r.handle }),
              });
              const v = await res.json().catch(() => ({}));
              b.textContent = res.ok ? (v.pending ? "Waiting for approval" : `Shared with ${who}`) : (v.error || "Couldn't share it");
            } catch { b.textContent = "Couldn't share it"; b.disabled = false; }
          });
          line.append(b);
        }
      }
      return line;
    }

    async function load() {
      const res = await fetch(api, { credentials: "same-origin", cache: "no-store" });
      if (!res.ok) return;
      state = await res.json();
      if (state.status !== "gone" && state.status !== "unknown") starting = false;
      paintAttach();
      if (seenAgent < 0) seenAgent = agentCount();
      render();
      // The review screen (review.js) follows the rounds and what's marked done.
      document.dispatchEvent(new CustomEvent("pages:chat", { detail: state }));
    }

    async function post(path, body) {
      const res = await fetch(path, {
        method: "POST",
        credentials: "same-origin",
        headers: { "Content-Type": "application/json", "X-Pages-Chat": token },
        body: JSON.stringify(body),
      });
      let v = {};
      try { v = await res.json(); } catch { /* empty */ }
      if (!res.ok) throw new Error(v.error || `Couldn't send it (${res.status})`);
      return v;
    }

    async function send(text, quote, items = []) {
      errorLine.hidden = true;
      const images = items.filter((a) => a.kind === "picture").map((a) => ({ data: a.data }));
      const files = items.filter((a) => a.kind === "file").map((a) => ({ name: a.name, data: a.data }));
      const v = await post(api, { text, quote: quote || undefined, images, files });
      // Pictures stay drawn from this browser's copies while the page is open: the service keeps none once sent.
      const urls = items.map((a) => a.url || null);
      if (urls.some(Boolean)) shownPictures.set(v.message.id, urls);
      if (v.told && !v.message.told) v.message.told = v.told;
      state.messages.push(v.message);
      render();
    }

    // Stops its turn; a message waiting for it goes as soon as it's idle.
    async function stop() {
      errorLine.hidden = true;
      stopping = true;
      setStatus();
      try {
        await post(`${api}/stop`, {});
      } catch (e) {
        errorLine.textContent = e.message;
        errorLine.hidden = false;
      } finally {
        stopping = false;
        setStatus();
      }
    }
    stopBtn.addEventListener("click", stop);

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
    // A draft past one line takes the row's whole width, with the buttons on a row under it, until it's emptied
    // (Nathan, 10 Dec 2026: Stop and Send squeezed a multi-line message; DESIGN.md "Chat").
    const grow = (t) => {
      const row = t.closest(".composer-row");
      if (row) {
        if (!t.value) row.classList.remove("is-multiline");
        else if (!row.classList.contains("is-multiline")) {
          t.style.height = "auto";
          const line = parseFloat(getComputedStyle(t).lineHeight) || 22;
          if (t.value.includes("\n") || t.scrollHeight > line * 2.2) row.classList.add("is-multiline");
        }
      }
      t.style.height = "auto";
      t.style.height = `${Math.min(t.scrollHeight, 128)}px`;
    };
    box.addEventListener("input", () => grow(box));
    box.addEventListener("keydown", (e) => {
      if (e.key === "Enter" && !e.shiftKey && !e.isComposing) { e.preventDefault(); form.requestSubmit(); }
    });
    form.addEventListener("submit", async (e) => {
      e.preventDefault();
      const text = box.value.trim();
      if (!text && !attached.length) return;
      if (chars(text) > maxText) { showLimit(); return; }
      const items = attached;
      try {
        await send(text, pendingQuote, items);
        box.value = "";
        grow(box);
        setQuote(null);
        attached = [];
        notice = "";
        drawAttached();
      } catch (err) {
        errorLine.textContent = err.message;
        errorLine.hidden = false;
      }
    });
    panel.querySelector(".x").addEventListener("click", () => setQuote(null));

    // ------------------------------------------------ attachments and the length banner (sc-10554)

    const banner = side.querySelector(".limit-banner");
    const bannerText = banner.querySelector(".limit-text");
    const asFile = banner.querySelector(".limit-file");
    const list = side.querySelector(".attachments");
    const attachBtn = side.querySelector(".attach");
    const picker = side.querySelector(".attach-input");
    const sendBtn = side.querySelector(".send");
    const fmt = (n) => n.toLocaleString("en-US");
    const size = (n) => (n >= 1 << 20 ? `${(n / (1 << 20)).toFixed(1)} MB` : `${Math.max(1, Math.ceil(n / 1024))} KB`);
    const stamp = () => {
      const d = new Date();
      const p = (n) => String(n).padStart(2, "0");
      return `${d.getFullYear()}${p(d.getMonth() + 1)}${p(d.getDate())}-${p(d.getHours())}${p(d.getMinutes())}${p(d.getSeconds())}`;
    };
    const takes = () => (state.takes || {});
    const count = (kind) => attached.filter((a) => a.kind === kind).length;
    const total = () => attached.reduce((n, a) => n + a.bytes, 0);
    const allowed = () => Math.max(takes().pictures?.totalBytes || 0, takes().files?.totalBytes || 0);

    function tell(message) {
      errorLine.textContent = message;
      errorLine.hidden = false;
    }

    // The banner over the message box: quiet from 9,000 characters, a warning past the cap (sending held, with the
    // text offered as a file), or a note that a paste became a file.
    function showLimit() {
      const n = chars(box.value.trim());
      const over = n > maxText;
      banner.classList.toggle("is-over", over);
      banner.classList.toggle("is-note", !over && !!notice && n < nearText);
      asFile.hidden = !over || !takes().files;
      if (over) {
        bannerText.textContent = takes().files
          ? `Over the ${fmt(maxText)}-character limit: shorten it, or send it as a file.`
          : `Over the ${fmt(maxText)}-character limit: shorten it to send.`;
      } else if (n >= nearText) {
        bannerText.textContent = `${fmt(n)} / ${fmt(maxText)} characters`;
      } else {
        bannerText.textContent = notice;
      }
      banner.hidden = !over && n < nearText && !notice;
      sendBtn.disabled = over;
    }

    function drawAttached() {
      list.replaceChildren(...attached.map((a, i) => {
        const li = el("li", `attachment ${a.kind === "picture" ? "is-picture" : "is-file"}`);
        if (a.kind === "picture") {
          const img = el("img");
          img.src = a.url;
          img.alt = `Picture ${count("picture") > 1 ? i + 1 : ""} to send`.replace("  ", " ");
          li.append(img);
        } else {
          const ic = el("span", "attachment-icon");
          ic.innerHTML = icon("file");
          const name = el("span", "attachment-name", a.name);
          name.title = a.name;
          li.append(ic, name, el("span", "attachment-size", size(a.bytes)));
        }
        const x = el("button", "attachment-remove");
        x.type = "button";
        x.setAttribute("aria-label", `Remove ${a.kind === "picture" ? "this picture" : a.name}`);
        x.innerHTML = icon("x");
        x.addEventListener("click", () => {
          if (a.url) URL.revokeObjectURL(a.url);
          attached = attached.filter((b) => b !== a);
          drawAttached();
          box.focus();
        });
        li.append(x);
        return li;
      }));
      list.hidden = attached.length === 0;
      showLimit();
    }

    const base64 = (blob) => new Promise((done, fail) => {
      const r = new FileReader();
      r.onload = () => done(String(r.result).split(",")[1] || "");
      r.onerror = fail;
      r.readAsDataURL(blob);
    });
    // A picture drawn afresh as a JPEG of at most 2048 pixels a side, small enough for the session: its metadata (where
    // it was taken, the camera) stays behind, as from the phone and the dashboard.
    async function redraw(file, limit) {
      const bitmap = await createImageBitmap(file, { imageOrientation: "from-image" });
      let scale = Math.min(1, 2048 / Math.max(bitmap.width, bitmap.height));
      let out = null;
      for (let tries = 0; tries < 4 && !(out && out.size <= limit); tries++, scale *= 0.7) {
        const c = document.createElement("canvas");
        c.width = Math.max(1, Math.round(bitmap.width * scale));
        c.height = Math.max(1, Math.round(bitmap.height * scale));
        const g = c.getContext("2d");
        g.fillStyle = "#fff"; // JPEG has no transparency: a see-through picture goes on white
        g.fillRect(0, 0, c.width, c.height);
        g.drawImage(bitmap, 0, 0, c.width, c.height);
        for (const quality of [0.85, 0.7, 0.55]) {
          out = await new Promise((done) => c.toBlob(done, "image/jpeg", quality));
          if (out && out.size <= limit) break;
        }
      }
      bitmap.close();
      if (!out || out.size > limit) throw new Error("That picture is too big to send, even made smaller.");
      return out;
    }
    const isPicture = (f) => /^image\/(png|jpeg|gif|webp|heic|heif|avif|bmp)$/.test(f.type);

    async function add(files) {
      errorLine.hidden = true;
      const t = takes();
      for (const f of files) {
        try {
          if (t.pictures && isPicture(f)) {
            if (count("picture") >= t.pictures.max) throw new Error(`At most ${t.pictures.max} ${t.pictures.max === 1 ? "picture" : "pictures"} with one message.`);
            const blob = await redraw(f, t.pictures.maxBytes).catch((e) => { throw new Error(e.message.startsWith("That") ? e.message : "That picture couldn't be read here: try a PNG or JPEG."); });
            attached.push({ kind: "picture", name: f.name, data: await base64(blob), bytes: blob.size, url: URL.createObjectURL(blob) });
          } else if (t.files) {
            if (count("file") >= t.files.max) throw new Error(`At most ${t.files.max} ${t.files.max === 1 ? "file" : "files"} with one message.`);
            if (f.size > t.files.maxBytes) throw new Error(`${f.name} is too big: at most ${size(t.files.maxBytes)} a file.`);
            attached.push({ kind: "file", name: f.name || "file", data: await base64(f), bytes: f.size });
          } else {
            throw new Error(t.pictures ? `${session} takes pictures, not other files.` : `${session} doesn't take pictures or files.`);
          }
          if (total() > allowed()) {
            const a = attached.pop();
            if (a.url) URL.revokeObjectURL(a.url);
            throw new Error(`Those come to over ${size(allowed())} together: send some in another message.`);
          }
        } catch (e) {
          tell(e.message || "That file couldn't be read here.");
        }
      }
      drawAttached();
    }

    // Words as a text file: a paste past the limit, or the box's own text from the banner's button.
    function textFile(text, name) {
      const bytes = new TextEncoder().encode(text);
      const t = takes().files;
      if (!t || count("file") >= t.max || bytes.length > t.maxBytes || total() + bytes.length > allowed()) return false;
      const bin = Array.from(bytes, (b) => String.fromCharCode(b)).join("");
      attached.push({ kind: "file", name, data: btoa(bin), bytes: bytes.length });
      return true;
    }

    function sentAttachments(m) {
      const strip = el("ul", "sent-attachments");
      const urls = shownPictures.get(m.id) || [];
      m.attachments.forEach((a, i) => {
        const li = el("li", `attachment ${a.kind === "picture" && urls[i] ? "is-picture" : "is-file"}`);
        if (a.kind === "picture" && urls[i]) {
          const img = el("img");
          img.src = urls[i];
          img.alt = "A picture you sent";
          li.append(img);
        } else {
          const ic = el("span", "attachment-icon");
          ic.innerHTML = icon(a.kind === "picture" ? "image" : "file");
          const name = el("span", "attachment-name", a.kind === "picture" ? "Picture" : a.name);
          name.title = a.name;
          li.append(ic, name, el("span", "attachment-size", size(a.bytes)));
        }
        strip.append(li);
      });
      return strip;
    }

    function startAttachments() {
      box.addEventListener("input", () => { notice = ""; showLimit(); });
      asFile.addEventListener("click", () => {
        const text = box.value.trim();
        if (!textFile(text, `message-${stamp()}.txt`)) { tell("That's too big to send as a file here."); return; }
        box.value = "";
        grow(box);
        notice = "";
        drawAttached();
        box.focus();
      });
      box.addEventListener("paste", (e) => {
        const cd = e.clipboardData;
        const files = [...(cd?.files || [])];
        if (files.length && (takes().pictures || takes().files)) {
          e.preventDefault();
          add(files);
          return;
        }
        const text = cd?.getData("text/plain") || "";
        const kept = chars(box.value) - chars(box.value.slice(box.selectionStart, box.selectionEnd));
        // A short paste (a word, an autocorrection) stays in the box, as on the phone.
        if (!text || chars(text) < 20 || kept + chars(text) <= maxText) return;
        // Past the limit: never cut, never pasted in. It goes as a file, or, where files can't go, in as it is, and
        // the banner says to shorten it.
        const name = `pasted-text-${stamp()}.txt`;
        if (!textFile(text, name)) return;
        e.preventDefault();
        notice = `Your paste of ${fmt(chars(text))} characters is attached as ${name}.`;
        drawAttached();
      });
      attachBtn.addEventListener("click", () => picker.click());
      picker.addEventListener("change", () => { add([...picker.files]); picker.value = ""; });
      const hasFiles = (e) => [...(e.dataTransfer?.types || [])].includes("Files") && (takes().pictures || takes().files);
      form.addEventListener("dragover", (e) => {
        if (!hasFiles(e)) return;
        e.preventDefault();
        form.classList.add("is-dropping");
      });
      form.addEventListener("dragleave", (e) => { if (!form.contains(e.relatedTarget)) form.classList.remove("is-dropping"); });
      form.addEventListener("drop", (e) => {
        form.classList.remove("is-dropping");
        if (!hasFiles(e)) return;
        e.preventDefault();
        add([...e.dataTransfer.files]);
      });
    }

    // What the session takes decides whether there's anything to attach.
    function paintAttach() {
      const t = takes();
      attachBtn.hidden = !(t.pictures || t.files);
      picker.accept = t.files ? "" : "image/*";
      if (!state.canAsk) attachBtn.hidden = true;
    }
    startAttachments();

    function setQuote(q) {
      pendingQuote = q;
      panel.hidden = !q;
      if (q) panel.querySelector(".qtext").textContent = q.text;
    }

    // ------------------------------------------------ selecting text

    let pill = null;
    let inline = null;
    const touch = window.matchMedia("(pointer: coarse)").matches;
    const phone = () => touch || window.innerWidth < 600;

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
      if (!text || chars(text) > maxText) return null;
      let offset = 0;
      try {
        const before = document.createRange();
        before.setStart(block, 0);
        before.setEnd(range.startContainer, range.startOffset);
        offset = before.toString().length;
      } catch { /* outside the block */ }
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
      if (phone()) {
        pill.classList.add("bottom");
      } else {
        const r = q.range.getClientRects()[0] || q.range.getBoundingClientRect();
        const all = q.range.getBoundingClientRect();
        pill.style.left = `${window.scrollX + all.left + all.width / 2}px`;
        pill.style.top = `${window.scrollY + r.top}px`;
      }
      pill.addEventListener("mousedown", (e) => e.preventDefault());
      // On a phone the quote goes into the chat, whose box sits above the keyboard; a box under the selection would
      // be covered by it.
      pill.addEventListener("click", () => {
        hidePill();
        if (!phone()) return openInline(q);
        setQuote({ src: q.src, text: q.text, offset: q.offset });
        window.getSelection()?.removeAllRanges();
        openChat(true);
      });
      document.body.append(pill);
    }

    function openInline(q) {
      hideInline();
      const quote = { src: q.src, text: q.text, offset: q.offset };
      const rect = q.range.getBoundingClientRect();
      inline = el("form", "inline-composer");
      inline.innerHTML = `<div class="to-line">To <b></b></div><div class="quote"><span class="qt"></span></div>
        <textarea class="box" rows="2"></textarea><p class="composer-error" role="alert" hidden></p>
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
      } catch { /* spans several elements: no mark */ }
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
        if (chars(text) > maxText) {
          err.textContent = `Over the ${maxText.toLocaleString("en-US")}-character limit: shorten it, or open the chat to send it as a file.`;
          err.hidden = false;
          return;
        }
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
    try { if (sessionStorage.getItem(`chat:${page}`) === "open") openChat(false); } catch { /* private mode */ }
  }

  // ---------------------------------------------------------------- sharing a page with people and with a link

  const sharePage = document.body.dataset.share;
  if (sharePage) startShare(sharePage);

  function startShare(page) {
    const token = document.body.dataset.shareToken;
    const api = `/_/share/${page.split("/").map(encodeURIComponent).join("/")}`;
    const svg = (d) => `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${d}</svg>`;
    const icons = {
      share: '<path d="M4 12v7a1 1 0 0 0 1 1h14a1 1 0 0 0 1-1v-7M16 6l-4-4-4 4M12 2v13"/>',
      globe: '<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3a14 14 0 0 1 0 18M12 3a14 14 0 0 0 0 18"/>',
      people: '<circle cx="9" cy="8" r="3.5"/><path d="M2.5 20a6.5 6.5 0 0 1 13 0M16 4.5a3.5 3.5 0 0 1 0 7M18 14a6 6 0 0 1 3.5 6"/>',
      x: '<path d="M6 6l12 12M18 6 6 18"/>',
    };

    const button = el("button", "btn btn-ghost btn-sm share-toggle");
    button.type = "button";
    button.setAttribute("aria-haspopup", "dialog");
    const end = document.querySelector(".appbar-end");
    end?.insertBefore(button, end.querySelector("form"));
    const withLink = document.body.dataset.shareLink === "1";
    const withPeople = document.body.dataset.sharePeople === "1";
    // shared: anyone with the link; people: how many people it's shared with.
    const paint = (shared, people) => {
      const on = shared || people > 0;
      button.classList.toggle("is-shared", on);
      button.innerHTML = `${svg(shared ? icons.globe : people ? icons.people : icons.share)}<span class="live-label">${on ? "Shared" : "Share"}</span>`;
      button.setAttribute("aria-label", shared ? "Shared with anyone who has the link" : people ? `Shared with ${people === 1 ? "1 person" : `${people} people`}` : "Share this page");
    };
    paint(document.body.dataset.shared === "1", 0);

    const title = document.title.replace(/ · Pages$/, "");
    const pane = el("dialog", "share-pane");
    pane.setAttribute("aria-labelledby", "share-title");
    pane.innerHTML = `
      <div class="share-head"><h2 id="share-title"></h2>
      <button class="btn btn-ghost icon-btn share-close" type="button" aria-label="Close">${svg(icons.x)}</button></div>
      <section class="share-section share-people" hidden>
        <form class="person-add">
          <input class="input person-handle" list="share-people-list" autocomplete="off" autocapitalize="none" spellcheck="false" placeholder="Handle, such as david" aria-label="Their handle">
          <button class="btn btn-primary person-share" type="submit">Share</button>
          <div class="share-until"><span id="share-until-label">For</span><div class="segmented person-days" role="radiogroup" aria-labelledby="share-until-label">
            <label><input type="radio" name="person-days" value="1"><span>A day</span></label><label><input type="radio" name="person-days" value="7"><span>A week</span></label><label><input type="radio" name="person-days" value="30"><span>30 days</span></label><label><input type="radio" name="person-days" value="" checked><span>No end</span></label>
          </div></div>
          <label class="check person-chat-row"><input type="checkbox" class="person-chat"> Can ask this page's agent for changes: it acts with your agent's access</label>
          <label class="check person-edit-row"><input type="checkbox" class="person-edit"> Can change the page themselves</label>
        </form>
        <datalist id="share-people-list"></datalist>
        <ul class="person-list"></ul>
        <div class="person-sent" hidden>
          <div class="link-row"><input class="input mono person-url" readonly aria-label="The page's address"><button class="btn person-copy" type="button">Copy</button></div>
          <p class="hint person-sent-note"></p>
        </div>
        <p class="hint person-denied" hidden>Only someone who may share this page can add people.</p>
        <p class="field-error person-error" role="alert" hidden></p>
      </section>
      <section class="share-section share-link">
        <label class="switch-row"><span class="switch-text"><b>Anyone with the link</b><span class="hint">can see this page without signing in</span></span>
        <input class="switch" type="checkbox" role="switch"></label>
        <div class="share-expiry"><span id="share-expiry-label">For</span><div class="segmented" role="radiogroup" aria-labelledby="share-expiry-label">
          <label><input type="radio" name="link-days" value="1"><span>A day</span></label><label><input type="radio" name="link-days" value="7"><span>A week</span></label><label><input type="radio" name="link-days" value="30"><span>30 days</span></label><label><input type="radio" name="link-days" value="" checked><span>No end</span></label>
        </div></div>
        <div class="share-on" hidden>
          <div class="link-row"><input class="input mono share-url" readonly aria-label="The link"><button class="btn btn-primary share-copy" type="button">Copy</button></div>
          <p class="hint share-gone" hidden>The link is shown only when it's made. A new link replaces it.</p>
          <p class="hint share-meta"></p>
          <div class="share-actions"><button class="btn btn-sm share-new" type="button">New link</button></div>
        </div>
        <p class="hint share-untrusted" hidden>This space's agent reads outside input, so the page may hold text strangers wrote. Read it before you share it.</p>
        <p class="hint share-denied" hidden>Only someone who may change this page can share it.</p>
        <p class="field-error share-error" role="alert" hidden></p>
      </section>`;
    document.body.append(pane);
    pane.querySelector("#share-title").textContent = `Share “${title}”`;
    const q = (s) => pane.querySelector(s);
    const sw = q(".switch");
    const expiry = q(".share-expiry");
    // The segmented controls' value and their disabled state, as a select's (sc-11058).
    const picked = (box) => box.querySelector("input:checked")?.value || "";
    const disable = (box, off) => box.querySelectorAll("input").forEach((i) => { i.disabled = off; });
    const days = q(".share-expiry .segmented");
    const on = q(".share-on");
    const urlBox = q(".share-url");
    const copy = q(".share-copy");
    const gone = q(".share-gone");
    const meta = q(".share-meta");
    const denied = q(".share-denied");
    const error = q(".share-error");
    const untrusted = q(".share-untrusted");
    const peopleSection = q(".share-people");
    const handle = q(".person-handle");
    const personDays = q(".person-days");
    const personShare = q(".person-share");
    const personList = q(".person-list");
    const suggestions = q("#share-people-list");
    const sent = q(".person-sent");
    const pageUrl = q(".person-url");
    const personCopy = q(".person-copy");
    const sentNote = q(".person-sent-note");
    const personDenied = q(".person-denied");
    const personError = q(".person-error");
    q(".share-link").hidden = !withLink;
    peopleSection.hidden = !withPeople;
    let state = { shared: document.body.dataset.shared === "1", canShare: false };
    let people = { shares: [], mayShare: false };
    let url = null;
    let busy = false;
    let peopleBusy = false;
    let suggested = false;

    const day = (iso) => new Date(iso).toLocaleDateString([], { day: "numeric", month: "short", year: "numeric" });
    function render() {
      sw.checked = !!state.shared;
      sw.disabled = busy || !state.canShare && !(state.shared && state.mine);
      expiry.hidden = !!state.shared || !state.canShare;
      disable(days, busy || !state.canShare);
      on.hidden = !state.shared;
      denied.hidden = state.canShare || !!state.error;
      untrusted.hidden = !state.untrusted || !!state.shared || !state.canShare;
      const link = state.shared && url;
      urlBox.closest(".link-row").hidden = !link;
      gone.hidden = !state.shared || !!link;
      if (link) urlBox.value = url;
      if (state.shared) {
        const by = state.mine ? "Shared by you" : state.by ? `Shared by ${state.by.replace(/^person:/, "")}` : "Shared";
        const at = state.at ? ` on ${day(state.at)}` : "";
        meta.textContent = `${by}${at}. ${state.expires ? `Expires ${day(state.expires)}.` : "Doesn't expire."} It shows the page as it changes.`;
      }
      q(".share-new").disabled = busy || !state.canShare;
      paint(withLink && !!state.shared, people.shares.length);
      renderPeople();
    }
    function renderPeople() {
      if (!withPeople) return;
      const off = peopleBusy || !people.mayShare;
      handle.disabled = personShare.disabled = q(".person-chat").disabled = q(".person-edit").disabled = off;
      disable(personDays, off);
      personDenied.hidden = people.mayShare || !!people.error || people.shares.length > 0;
      personList.replaceChildren(...people.shares.map((s) => {
        const li = el("li", "person-item");
        const who = el("span", "person-who");
        const name = el("b");
        name.textContent = s.name || s.handle;
        const meta = el("span", "hint");
        const bits = [];
        if (s.name && s.handle) bits.push(s.handle);
        if (s.by) bits.push(`by ${s.by}`);
        if (s.until) bits.push(`until ${day(s.until)}`);
        if (s.chat) bits.push("can ask its agent");
        if (s.edit) bits.push("can change it");
        meta.textContent = bits.join(" · ");
        who.append(name, meta);
        li.append(who);
        const remove = el("button", "btn btn-ghost btn-sm person-remove");
        remove.type = "button";
        remove.textContent = "Remove";
        remove.disabled = peopleBusy;
        remove.addEventListener("click", () => peopleCall(`/people/${encodeURIComponent(s.id)}/remove`));
        li.append(remove);
        return li;
      }));
      if (people.error) failPeople(people.error);
    }
    function failPeople(msg) {
      personError.textContent = msg;
      personError.hidden = !msg;
    }
    async function peopleCall(path, body) {
      peopleBusy = true;
      failPeople("");
      render();
      try {
        const res = await fetch(`${api}${path}`, {
          method: "POST",
          credentials: "same-origin",
          headers: { "content-type": "application/json", "x-pages-share": token },
          body: JSON.stringify(body || {}),
        });
        const data = await res.json().catch(() => ({}));
        if (!res.ok) throw new Error(data.error || "That didn't work. Try again.");
        if (data.people) people = data.people;
        return data;
      } catch (e) {
        failPeople(e.message);
        return null;
      } finally {
        peopleBusy = false;
        render();
      }
    }
    async function suggest() {
      if (suggested || !people.mayShare) return;
      suggested = true;
      try {
        const res = await fetch(`${api}/people/suggest`, { credentials: "same-origin", cache: "no-store" });
        const data = await res.json().catch(() => ({}));
        suggestions.replaceChildren(...(data.people || []).map((p) => {
          const o = el("option");
          o.value = p.handle;
          if (p.name) o.label = p.name;
          return o;
        }));
      } catch { suggested = false; }
    }
    function fail(msg) {
      error.textContent = msg;
      error.hidden = !msg;
    }
    async function call(path, body) {
      busy = true;
      render();
      fail("");
      try {
        const res = await fetch(`${api}${path}`, {
          method: "POST",
          credentials: "same-origin",
          headers: { "content-type": "application/json", "x-pages-share": token },
          body: JSON.stringify(body || {}),
        });
        const data = await res.json().catch(() => ({}));
        if (!res.ok) throw new Error(data.error || "That didn't work. Try again.");
        state = { ...state, ...data };
        if (!data.shared) { state = { shared: false, canShare: state.canShare }; url = null; }
        if (data.url) url = data.url;
      } catch (e) {
        fail(e.message);
      } finally {
        busy = false;
        render();
      }
    }
    async function load() {
      try {
        const res = await fetch(api, { credentials: "same-origin", cache: "no-store" });
        const data = await res.json().catch(() => ({}));
        if (!res.ok) throw new Error(data.error || "Sharing can't be checked right now.");
        state = { mine: false, ...data };
        if (data.people) people = data.people;
        fail(data.error || "");
        suggest();
      } catch (e) {
        fail(e.message);
      }
      render();
    }

    sw.addEventListener("change", () => {
      if (sw.checked) call("", picked(days) ? { days: Number(picked(days)) } : {});
      else call("/unshare");
    });
    q(".share-new").addEventListener("click", (e) => {
      if (!armed(e.currentTarget, "Make a new one? The current link stops working")) return;
      // The same length of time as the link it replaces.
      const d = state.expires && state.at ? Math.ceil((Date.parse(state.expires) - Date.parse(state.at)) / 86400000) : 0;
      call("", d > 0 ? { days: Math.min(d, state.maxDays || 365) } : {});
    });
    copy.addEventListener("click", async () => {
      try { await navigator.clipboard.writeText(urlBox.value); } catch { urlBox.select(); document.execCommand("copy"); }
      copy.textContent = "Copied";
      setTimeout(() => { copy.textContent = "Copy"; }, 1500);
    });
    urlBox.addEventListener("focus", () => urlBox.select());
    q(".person-add").addEventListener("submit", async (e) => {
      e.preventDefault();
      const who = handle.value.trim();
      if (!who) { handle.focus(); return; }
      sent.hidden = true;
      const body = { with: who, chat: q(".person-chat").checked, edit: q(".person-edit").checked };
      if (picked(personDays)) body.days = Number(picked(personDays));
      const data = await peopleCall("/people", body);
      if (!data) return;
      handle.value = "";
      if (data.pending) { failPeople(data.message || "It waits for approval."); return; }
      const name = data.added && (data.added.name || data.added.handle) || who;
      pageUrl.value = location.origin + location.pathname;
      sentNote.textContent = `Send ${name} this address. They sign in to open it.`;
      sent.hidden = false;
    });
    personCopy.addEventListener("click", async () => {
      try { await navigator.clipboard.writeText(pageUrl.value); } catch { pageUrl.select(); document.execCommand("copy"); }
      personCopy.textContent = "Copied";
      setTimeout(() => { personCopy.textContent = "Copy"; }, 1500);
    });
    pageUrl.addEventListener("focus", () => pageUrl.select());
    q(".share-close").addEventListener("click", () => pane.close());
    pane.addEventListener("click", (e) => { if (e.target === pane) pane.close(); });
    button.addEventListener("click", () => {
      fail("");
      failPeople("");
      sent.hidden = true;
      render();
      pane.showModal();
      load();
    });
  }
  // ---------------------------------------------------------------- history and restoring a version

  const historyHref = document.body.dataset.history;
  if (historyHref) {
    const end = document.querySelector(".appbar-end");
    const a = el("a", "btn btn-ghost btn-sm history-link");
    a.href = historyHref;
    a.innerHTML = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 12a9 9 0 1 0 3-6.7L3 8M3 3v5h5M12 7v5l3 2"/></svg><span class="live-label">History</span>';
    a.setAttribute("aria-label", "This page's history");
    end?.insertBefore(a, end.querySelector("form"));
  }

  const restoreButton = document.getElementById("restore");
  if (restoreButton) {
    const note = document.getElementById("restore-note");
    restoreButton.addEventListener("click", async () => {
      restoreButton.disabled = true;
      try {
        const res = await fetch(restoreButton.dataset.restore, {
          method: "POST",
          credentials: "same-origin",
          headers: { "x-pages-edit": restoreButton.dataset.editToken },
        });
        const data = await res.json().catch(() => ({}));
        if (!res.ok) throw new Error(data.error || `The service answered ${res.status}.`);
        saidAfter("Restored that version: it's the page's latest now, and the one it replaced is kept in its history.", location.pathname.replace(/[^/]+\/$/, ""));
      } catch (e) {
        note.textContent = e.message;
        note.classList.add("is-error");
        restoreButton.disabled = false;
      }
    });
  }
  // ---------------------------------------------------------------- editing a page (sc-8878)

  const editPage = document.body.dataset.edit;
  if (editPage) startEditing(editPage);

  function startEditing(page) {
    const token = document.body.dataset.editToken;
    const api = `/_/edit/${page.split("/").map(encodeURIComponent).join("/")}`;
    const end = document.querySelector(".appbar-end");
    const button = el("button", "btn btn-ghost btn-sm edit-toggle");
    button.type = "button";
    button.innerHTML = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 20h4L19 9l-4-4L4 16v4zM14 6l4 4"/></svg><span class="live-label">Edit</span>';
    button.setAttribute("aria-label", "Edit this page");
    end?.insertBefore(button, end.querySelector(".history-link") || end.querySelector("form"));

    const call = async (path, body) => {
      const res = await fetch(api + path, {
        method: "POST",
        credentials: "same-origin",
        headers: { "content-type": "application/json", "x-pages-edit": token },
        body: JSON.stringify(body || {}),
      });
      const data = await res.json().catch(() => ({}));
      return { ok: res.ok, status: res.status, data };
    };

    let ed = null; // the CodeMirror editor
    let base = "";
    let saved = "";
    let beatTimer = 0;
    let previewTimer = 0;
    let root = null;

    const loadEditor = () => window.PagesEditor ? Promise.resolve() : new Promise((ok, fail) => {
      const s = document.createElement("script");
      s.src = "/_/assets/editor.js";
      s.onload = ok;
      s.onerror = () => fail(new Error("The editor didn't load: check your connection and try again."));
      document.head.append(s);
    });

    const phone = () => window.matchMedia("(max-width: 48rem)").matches;
    const dirty = () => ed && ed.getText() !== saved;

    function say(text, kind) {
      const s = root?.querySelector(".editor-status");
      if (!s) return;
      s.textContent = text;
      s.dataset.kind = kind || "";
    }

    async function open() {
      button.disabled = true;
      try {
        const [started] = await Promise.all([call("/start"), loadEditor()]);
        if (!started.ok) throw new Error(started.data.error || `The service answered ${started.status}.`);
        build(started.data);
      } catch (e) {
        alertBox(e.message);
      } finally {
        button.disabled = false;
      }
    }

    function alertBox(text) {
      const c = content();
      c?.querySelector(".edit-refused")?.remove();
      const n = el("p", "edit-refused", text);
      n.setAttribute("role", "alert");
      c?.prepend(n);
      setTimeout(() => n.remove(), 8000);
    }

    function build({ text, base: b, others, lapse }) {
      base = b;
      saved = text;
      document.body.classList.add("editing");
      button.hidden = true;
      const main = document.querySelector("main.wrap");
      main.hidden = true;
      root = el("div", "editor");
      root.dataset.view = "source";
      let split = 50;
      try { split = Number(localStorage.getItem("pages-editor-split")) || 50; } catch { /* no storage */ }
      root.style.setProperty("--split", `${split}%`);
      root.innerHTML = `
        <div class="editor-bar">
          <div class="editor-views" role="tablist" aria-label="Show">
            <button type="button" role="tab" class="btn btn-sm" data-view="source" aria-selected="true">Source</button>
            <button type="button" role="tab" class="btn btn-sm" data-view="preview" aria-selected="false">Preview</button>
          </div>
          <span class="editor-status" aria-live="polite"></span>
          <div class="editor-actions">
            <button type="button" class="btn btn-ghost btn-sm editor-cancel">Cancel</button>
            <button type="button" class="btn btn-primary btn-sm editor-save">Save</button>
          </div>
        </div>
        <div class="editor-banner" role="status" hidden>
          <p class="editor-banner-text"></p>
          <div class="editor-banner-actions">
            <button type="button" class="btn btn-sm editor-theirs">See the change</button>
            <button type="button" class="btn btn-primary btn-sm editor-merge">Merge into my draft</button>
          </div>
          <div class="editor-theirs-diff" hidden></div>
        </div>
        <div class="editor-panes">
          <section class="editor-source" aria-label="Markdown"></section>
          <div class="editor-handle" role="separator" aria-orientation="vertical" aria-label="Resize" tabindex="0" aria-valuemin="20" aria-valuemax="80" aria-valuenow="${split}"></div>
          <section class="editor-preview" aria-label="Preview"><div class="wrap editor-preview-page"></div></section>
        </div>`;
      main.after(root);
      const q = (sel) => root.querySelector(sel);
      ed = window.PagesEditor.create(q(".editor-source"), {
        doc: text,
        onChange: () => { schedulePreview(); say(dirty() ? "Not saved yet" : ""); },
        onSave: () => save(),
      });
      if (others?.length) say(`${others.join(", ")} ${others.length === 1 ? "is" : "are"} editing this page too.`, "warn");
      renderPreview();
      // Views (the phone's toggle).
      for (const b of root.querySelectorAll("[data-view]")) {
        b.addEventListener("click", () => {
          root.dataset.view = b.dataset.view;
          for (const o of root.querySelectorAll("[data-view]")) o.setAttribute("aria-selected", String(o === b));
          if (b.dataset.view === "source") ed.focus();
        });
      }
      // Resizing the split.
      const handle = q(".editor-handle");
      const setSplit = (v) => {
        split = Math.max(20, Math.min(80, v));
        root.style.setProperty("--split", `${split}%`);
        handle.setAttribute("aria-valuenow", String(Math.round(split)));
        try { localStorage.setItem("pages-editor-split", String(Math.round(split))); } catch { /* no storage */ }
      };
      handle.addEventListener("pointerdown", (e) => {
        handle.setPointerCapture(e.pointerId);
        const panes = q(".editor-panes").getBoundingClientRect();
        const move = (m) => setSplit(((m.clientX - panes.left) / panes.width) * 100);
        const up = () => { handle.removeEventListener("pointermove", move); handle.removeEventListener("pointerup", up); };
        handle.addEventListener("pointermove", move);
        handle.addEventListener("pointerup", up);
      });
      handle.addEventListener("keydown", (e) => {
        if (e.key === "ArrowLeft") { setSplit(split - 5); e.preventDefault(); }
        if (e.key === "ArrowRight") { setSplit(split + 5); e.preventDefault(); }
      });
      // A block in the preview jumps to its source.
      q(".editor-preview").addEventListener("click", (e) => {
        if (e.target.closest("a")) return;
        const block = e.target.closest("[data-src]");
        if (!block) return;
        const start = Number(block.dataset.src.split("-")[0]);
        if (Number.isFinite(start)) {
          if (phone()) root.querySelector('[data-view="source"]').click();
          ed.revealByte(start);
        }
      });
      // Pictures pasted or dropped.
      const source = q(".editor-source");
      source.addEventListener("paste", (e) => {
        const files = [...(e.clipboardData?.files || [])].filter((f) => f.type.startsWith("image/"));
        if (files.length) { e.preventDefault(); files.forEach(upload); }
      }, true);
      source.addEventListener("dragover", (e) => { if (e.dataTransfer?.types.includes("Files")) e.preventDefault(); });
      source.addEventListener("drop", (e) => {
        const files = [...(e.dataTransfer?.files || [])].filter((f) => f.type.startsWith("image/"));
        if (files.length) { e.preventDefault(); files.forEach(upload); }
      }, true);
      q(".editor-save").addEventListener("click", save);
      q(".editor-cancel").addEventListener("click", cancel);
      q(".editor-theirs").addEventListener("click", showTheirs);
      q(".editor-merge").addEventListener("click", mergeTheirs);
      document.addEventListener("pages:changed", beat);
      window.addEventListener("beforeunload", warnUnsaved);
      beatTimer = setInterval(beat, Math.min(20, (lapse || 120) / 4) * 1000);
      ed.focus();
    }

    function warnUnsaved(e) {
      if (dirty()) { e.preventDefault(); e.returnValue = ""; }
    }

    function schedulePreview() {
      clearTimeout(previewTimer);
      previewTimer = setTimeout(renderPreview, 250);
    }

    async function renderPreview() {
      if (!ed) return;
      const r = await call("/preview", { text: ed.getText() }).catch(() => null);
      const target = root?.querySelector(".editor-preview-page");
      if (!r?.ok || !target) return;
      // The service's own renderer, as reading shows the page: safe links, no scripts.
      target.innerHTML = r.data.html;
      markTall(target);
    }

    async function upload(file) {
      if (file.size > 10 * 1024 * 1024) { say("A picture may be at most 10 MB.", "bad"); return; }
      say(`Adding ${file.name || "the picture"}…`);
      const res = await fetch(`${api}/upload?name=${encodeURIComponent(file.name || "picture")}`, {
        method: "POST",
        credentials: "same-origin",
        headers: { "x-pages-edit": token, "content-type": "application/octet-stream" },
        body: file,
      }).catch(() => null);
      const data = await res?.json().catch(() => ({}));
      if (!res?.ok) { say(data?.error || "The picture couldn't be added.", "bad"); return; }
      const alt = (file.name || "Picture").replace(/\.[a-z]+$/i, "");
      ed.insert(`![${alt}](${data.path})\n`);
      say(`Added ${data.path}.`);
    }

    async function beat() {
      if (!ed) return;
      const r = await call("/beat", { base }).catch(() => null);
      if (!r?.ok) return;
      if (r.data.changed) {
        const t = root.querySelector(".editor-banner-text");
        t.textContent = "This page was changed while you edit (by its agent, or another machine). See the change, then merge it into your draft before saving.";
        root.querySelector(".editor-banner").hidden = false;
      }
    }

    async function showTheirs() {
      const box = root.querySelector(".editor-theirs-diff");
      const r = await call("/theirs", { base });
      if (!r.ok) { say(r.data.error || "The change couldn't be read.", "bad"); return; }
      if (r.data.by) root.querySelector(".editor-banner-text").textContent = `${r.data.by} changed this page while you edit. Merge it into your draft before saving.`;
      box.innerHTML = r.data.diff; // the service's escaped diff
      box.hidden = false;
    }

    async function mergeTheirs() {
      const r = await call("/merge", { base, text: ed.getText() });
      if (!r.ok) { say(r.data.error || "The change couldn't be merged.", "bad"); return; }
      ed.setText(r.data.text);
      base = r.data.base;
      root.querySelector(".editor-banner").hidden = true;
      root.querySelector(".editor-theirs-diff").hidden = true;
      say(r.data.conflicts
        ? `Merged, with ${r.data.conflicts === 1 ? "1 conflict" : `${r.data.conflicts} conflicts`} marked “<<<<<<< yours”: choose what to keep, then save.`
        : "Merged: your draft now has the page's change too.", r.data.conflicts ? "warn" : "");
      schedulePreview();
    }

    async function save() {
      if (!ed) return;
      const text = ed.getText();
      if (/^<{7} yours$/m.test(text)) { say("Your draft still has a conflict marked “<<<<<<< yours”: choose what to keep first.", "bad"); return; }
      const b = root.querySelector(".editor-save");
      b.disabled = true;
      say("Saving…");
      const r = await call("/save", { base, text }).catch(() => ({ ok: false, data: {} }));
      b.disabled = false;
      if (r.status === 409) {
        root.querySelector(".editor-banner-text").textContent = "This page was changed while you edit. Merge the change into your draft, then save again.";
        root.querySelector(".editor-banner").hidden = false;
        say("Not saved: the page changed.", "bad");
        return;
      }
      if (!r.ok) { say(r.data.error || "It couldn't be saved.", "bad"); return; }
      saved = text;
      close();
      said("Saved. The page shows your change now.");
    }

    async function cancel(e) {
      if (dirty() && !armed(e.currentTarget, "Discard your changes?")) return;
      await call("/cancel").catch(() => null);
      close();
    }

    function close() {
      clearInterval(beatTimer);
      clearTimeout(previewTimer);
      document.removeEventListener("pages:changed", beat);
      window.removeEventListener("beforeunload", warnUnsaved);
      ed?.destroy();
      ed = null;
      root?.remove();
      root = null;
      document.body.classList.remove("editing");
      document.querySelector("main.wrap").hidden = false;
      button.hidden = false;
      refresh().catch(() => {});
    }

    button.addEventListener("click", open);
    if (new URLSearchParams(location.search).get("edit") === "1") open();
  }
})();
