// fleetlayer-pages: reviewing a page's audio or video file (sc-12396). Each player on a page with a chat gets a Review
// button; the review screen takes the page's place (?review=<file>) with the chat still beside it. Comments are drafts,
// kept in this browser, until "Send review" sends them to the page's agent as one message, each marked frame as a
// picture with the mark drawn on it. Each review sent is a round; the earlier rounds show under the drafts with what
// the agent marked done, and a round about an earlier cut of the file plays that cut from the page's history. Audio
// gets a waveform on its timeline. The page works without this script.
"use strict";

(() => {
  const body = document.body;
  const page = body.dataset.chat;
  if (!page) return;
  const token = body.dataset.chatToken;
  const session = body.dataset.chatSession || "the agent";
  const api = `/_/chat/${page.split("/").map(encodeURIComponent).join("/")}`;
  const content = document.getElementById("content");
  if (!content) return;
  const reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)");

  const el = (tag, cls, text) => {
    const e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text !== undefined) e.textContent = text;
    return e;
  };
  const button = (cls, text, label) => {
    const b = el("button", cls, text);
    b.type = "button";
    if (label) b.setAttribute("aria-label", label);
    return b;
  };

  // A moment as the review reads it: 0:12.4, or 1:02:03.0 past an hour (the server writes the same for the agent).
  const time = (ms) => {
    const tenths = Math.floor(Math.max(0, ms) / 100);
    const h = Math.floor(tenths / 36000);
    const m = Math.floor(tenths / 600) % 60;
    const s = Math.floor(tenths / 10) % 60;
    const t = tenths % 10;
    const ss = String(s).padStart(2, "0");
    return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${ss}.${t}` : `${m}:${ss}.${t}`;
  };
  const place = (c) => (c.at == null ? "Whole file" : c.end != null ? `${time(c.at)}–${time(c.end)}` : time(c.at));
  const isMedia = (src) => /\.(mp3|m4a|aac|wav|ogg|oga|opus|flac|mp4|webm|mov|m4v)$/i.test(src.split(/[?#]/)[0]);
  const isVideo = (src) => /\.(mp4|webm|mov|m4v)$/i.test(src.split(/[?#]/)[0]);
  // The file as the page's Markdown names it: the player's src without the cache-busting query.
  const fileOf = (media) => (media.getAttribute("src") || "").split(/[?#]/)[0];

  // ---------------------------------------------------------------- the Review button under each player

  function decorate() {
    for (const media of content.querySelectorAll("figure > audio, figure > video")) {
      const fig = media.parentElement;
      if (fig.querySelector(".review-open")) continue;
      const file = fileOf(media);
      if (!isMedia(file) || file.includes("/../") || file.startsWith("/") || /^[a-z]+:/i.test(file)) continue;
      const b = button("btn btn-sm review-open", "Review");
      b.addEventListener("click", () => open(file, 0, true));
      fig.append(b);
    }
  }
  new MutationObserver(decorate).observe(content, { childList: true, subtree: true });
  decorate();

  // ---------------------------------------------------------------- drafts, kept in this browser

  const draftKey = (file) => `fleetlayer-pages-review:${page}:${file}`;
  function readDraft(file) {
    try {
      const d = JSON.parse(localStorage.getItem(draftKey(file)) || "null");
      if (d && Array.isArray(d.comments)) return { comments: d.comments, note: d.note || "" };
    } catch { /* a draft that can't be read starts over */ }
    return { comments: [], note: "" };
  }
  // Whether the draft could be kept: a browser out of room keeps it only while the page is open.
  function keepDraft(file, d) {
    try {
      if (!d.comments.length && !d.note) localStorage.removeItem(draftKey(file));
      else localStorage.setItem(draftKey(file), JSON.stringify(d));
      return true;
    } catch { return false; }
  }

  // ---------------------------------------------------------------- the review screen

  let screen = null;

  function close(push) {
    if (!screen) return;
    screen.teardown();
    screen = null;
    content.hidden = false;
    if (push) {
      const u = new URL(location.href);
      u.searchParams.delete("review");
      u.searchParams.delete("t");
      history.pushState(null, "", u);
    }
  }

  function open(file, startMs, push) {
    close(false);
    const media = [...content.querySelectorAll("figure > audio, figure > video")].find((m) => fileOf(m) === file);
    if (push) {
      const u = new URL(location.href);
      u.searchParams.set("review", file);
      if (startMs) u.searchParams.set("t", (startMs / 1000).toFixed(1));
      else u.searchParams.delete("t");
      history.pushState(null, "", u);
    }
    screen = build(file, media, startMs || 0);
    content.hidden = true;
    content.after(screen.root);
    window.scrollTo(0, 0);
  }

  function fromAddress() {
    const u = new URL(location.href);
    const file = u.searchParams.get("review");
    if (!file || !isMedia(file)) return close(false);
    const t = parseFloat(u.searchParams.get("t") || "0");
    if (screen && screen.file === file) return screen.seek(Number.isFinite(t) ? t * 1000 : 0);
    open(file, Number.isFinite(t) ? t * 1000 : 0, false);
  }
  window.addEventListener("popstate", fromAddress);
  // The chat's review cards link to a moment: on this page, they open it here.
  document.addEventListener("click", (e) => {
    const a = e.target.closest && e.target.closest("a[data-review-file]");
    if (!a || e.metaKey || e.ctrlKey || e.shiftKey) return;
    e.preventDefault();
    // Where the chat covers the page (a phone), it steps aside so the review shows.
    if (window.matchMedia("(max-width: 68.99rem)").matches) document.querySelector(".chat-close")?.click();
    const at = Number(a.dataset.reviewAt || 0);
    if (screen && screen.file === a.dataset.reviewFile) screen.seek(at);
    else open(a.dataset.reviewFile, at, true);
  });
  fromAddress();

  function build(file, pageMedia, startMs) {
    const video = isVideo(file);
    const name = file.split("/").pop();
    const draft = readDraft(file);
    let takes = null; // the session's limits for pictures, once the chat's state is read
    let canAsk = true;
    let sending = false;
    let pending = { at: null, end: null, mark: null }; // the comment being written
    let rounds = []; // the file's reviews sent from this page, oldest first: {n, at, cut, comments, waiting}
    let cutNow = null; // the file's cut on the page now, as the page's history last kept it
    let playingCut = null; // the earlier cut being played, while one is
    let seekOnLoad = startMs;
    let editing = -1;
    let cleanups = [];
    const on = (target, ev, fn, opts) => {
      target.addEventListener(ev, fn, opts);
      cleanups.push(() => target.removeEventListener(ev, fn, opts));
    };

    const root = el("section", "review");
    root.setAttribute("aria-labelledby", "review-title");
    const back = el("a", "review-back", "Back to the page");
    back.href = location.pathname;
    on(back, "click", (e) => { e.preventDefault(); close(true); });
    const h1 = el("h1", "review-title", `Review of ${name}`);
    h1.id = "review-title";
    root.append(back, h1);

    // While an earlier cut plays, a line says so, with the way back.
    const cutNote = el("div", "notice is-info review-cut-note");
    cutNote.setAttribute("role", "status");
    cutNote.hidden = true;
    root.append(cutNote);

    const stage = el("div", `review-stage ${video ? "is-video" : "is-audio"}`);
    const player = el(video ? "video" : "audio");
    const pageSrc = pageMedia?.getAttribute("src") || file;
    player.src = pageSrc;
    player.preload = "metadata";
    if (video) player.playsInline = true;
    stage.append(player);
    let canvas = null;
    if (video) {
      canvas = el("canvas", "review-marks");
      canvas.setAttribute("aria-hidden", "true");
      stage.append(canvas);
    }
    root.append(stage);

    // Transport: play, the time, the keys.
    const transport = el("div", "review-transport");
    const play = button("btn btn-sm review-play", "Play");
    const now = el("span", "review-now", "0:00.0");
    const total = el("span", "review-total", "");
    const clock = el("span", "review-clock");
    clock.append(now, total);
    const keys = el("details", "review-keys");
    keys.append(el("summary", "", "Keys"));
    const keyList = el("dl");
    for (const [k, v] of [
      ["Space", "Play or pause"], ["J  L", "Back or on 5 seconds"], ["K", "Pause"], [",  .", "One frame back or on"],
      ["C", "Comment here"], ["I  O", "Start and end of a range"], ["Esc", "Clear the range or mark"],
    ]) {
      const dt = el("dt");
      for (const part of k.split("  ")) dt.append(el("kbd", "", part));
      keyList.append(dt, el("dd", "", v));
    }
    keys.append(keyList);
    transport.append(play, clock, keys);
    root.append(transport);

    // The timeline: comments marked on it, a range dragged on it, the playhead.
    const timeline = el("div", "review-timeline");
    timeline.setAttribute("role", "slider");
    timeline.setAttribute("aria-label", "Position");
    timeline.tabIndex = 0;
    const range = el("div", "review-range");
    range.hidden = true;
    const head = el("div", "review-head");
    const pins = el("div", "review-pins");
    // Audio's timeline shows its waveform, so a moment can be found by ear and by eye.
    const wave = video ? null : el("canvas", "review-wave");
    if (wave) {
      wave.setAttribute("aria-hidden", "true");
      timeline.classList.add("has-wave");
      timeline.append(wave);
    }
    timeline.append(range, pins, head);
    root.append(timeline);

    // Marks on a paused video's frame.
    let shape = "box";
    if (video) {
      const tools = el("div", "segmented review-tools");
      tools.setAttribute("role", "radiogroup");
      tools.setAttribute("aria-label", "Mark on the frame");
      for (const [v, label] of [["point", "Point"], ["box", "Box"], ["circle", "Circle"]]) {
        const l = el("label");
        const input = el("input");
        input.type = "radio";
        input.name = "review-shape";
        input.value = v;
        input.checked = v === shape;
        on(input, "change", () => { if (input.checked) shape = v; });
        l.append(input, el("span", "", label));
        tools.append(l);
      }
      const hint = el("span", "review-hint", "Pause, then draw on the frame to mark a place.");
      const row = el("div", "review-tool-row");
      row.append(tools, hint);
      root.append(row);
    }

    // The composer: what the next comment is about, and its words.
    const composer = el("form", "review-composer");
    const about = el("div", "review-about");
    const box = el("textarea", "input review-box");
    box.rows = 2;
    box.placeholder = "What should change here?";
    box.setAttribute("aria-label", "Comment");
    const add = button("btn review-add", "Add comment");
    add.type = "submit";
    const composerRow = el("div", "review-composer-row");
    composerRow.append(box, add);
    composer.append(about, composerRow);
    root.append(composer);

    // The drafts, then the review's own words and Send.
    const listHead = el("h2", "review-list-title", "Comments");
    const list = el("ol", "review-list");
    const empty = el("p", "review-empty", "Your comments show up here. Press C, or type above, to add one at the playhead.");
    const note = el("textarea", "input review-note");
    note.rows = 2;
    note.placeholder = "Anything about the whole review (optional)";
    note.setAttribute("aria-label", "A note with the review");
    note.value = draft.note;
    const status = el("div", "notice is-info review-status");
    status.setAttribute("role", "status");
    status.hidden = true;
    const send = button("btn btn-primary review-send", "Send review");
    const sendRow = el("div", "review-send-row");
    sendRow.append(send);
    root.append(listHead, empty, list, note, status, sendRow);

    // The rounds sent before, newest first.
    const roundsHead = el("h2", "review-list-title", "Earlier rounds");
    const roundsList = el("div", "review-rounds");
    roundsHead.hidden = true;
    root.append(roundsHead, roundsList);

    // ------------------------------------------------ playback

    const duration = () => (Number.isFinite(player.duration) ? player.duration * 1000 : 0);
    const nowMs = () => Math.round(player.currentTime * 1000);
    function seek(ms) {
      const d = duration();
      const t = Math.max(0, d ? Math.min(ms, d) : ms);
      player.currentTime = t / 1000;
      paintHead();
    }
    function paintHead() {
      const d = duration();
      now.textContent = time(nowMs());
      total.textContent = d ? ` / ${time(d)}` : "";
      const pct = d ? (nowMs() / d) * 100 : 0;
      head.style.transform = `translateX(${(pct / 100) * timeline.clientWidth}px)`;
      timeline.setAttribute("aria-valuenow", String(Math.round(nowMs() / 1000)));
      timeline.setAttribute("aria-valuetext", time(nowMs()));
      // The comment-to-be follows the playhead until it's pinned to a moment, a range or a mark.
      const at = about.querySelector(".review-at");
      if (at && editing < 0 && pending.at == null) at.textContent = time(nowMs());
    }
    let frame = 0;
    function tick() {
      paintHead();
      frame = player.paused ? 0 : requestAnimationFrame(tick);
    }
    on(player, "play", () => { play.textContent = "Pause"; clearMark(); tick(); });
    on(player, "pause", () => { play.textContent = "Play"; paintHead(); });
    on(player, "seeked", paintHead);
    on(player, "loadedmetadata", () => {
      timeline.setAttribute("aria-valuemax", String(Math.round(duration() / 1000)));
      if (seekOnLoad) seek(seekOnLoad);
      seekOnLoad = 0;
      paintAll();
    });
    on(play, "click", () => (player.paused ? player.play() : player.pause()));
    on(window, "resize", () => { paintHead(); paintPins(); paintRange(); sizeCanvas(); paintWave(); });

    // ------------------------------------------------ the timeline

    const msAt = (clientX) => {
      const r = timeline.getBoundingClientRect();
      return Math.round(Math.min(1, Math.max(0, (clientX - r.left) / r.width)) * duration());
    };
    let drag = null;
    on(timeline, "pointerdown", (e) => {
      if (e.button !== 0 || !duration()) return;
      timeline.setPointerCapture(e.pointerId);
      drag = { x: e.clientX, from: msAt(e.clientX), moved: false };
    });
    on(timeline, "pointermove", (e) => {
      if (!drag) return;
      if (!drag.moved && Math.abs(e.clientX - drag.x) < 5) return;
      drag.moved = true;
      const t = msAt(e.clientX);
      setRange(Math.min(drag.from, t), Math.max(drag.from, t));
    });
    on(timeline, "pointerup", (e) => {
      if (!drag) return;
      if (!drag.moved) seek(msAt(e.clientX));
      else seek(pending.at);
      drag = null;
    });
    on(timeline, "keydown", (e) => {
      if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
        e.preventDefault();
        seek(nowMs() + (e.key === "ArrowLeft" ? -1 : 1) * (e.shiftKey ? 1000 : 5000));
      }
    });

    function setRange(a, b) {
      if (b - a < 100 || playingCut) return;
      pending.at = a;
      pending.end = b;
      paintRange();
      paintAbout();
    }
    function paintRange() {
      const d = duration();
      range.hidden = !(d && pending.end != null);
      if (range.hidden) return;
      const w = timeline.clientWidth;
      range.style.left = `${(pending.at / d) * w}px`;
      range.style.width = `${((pending.end - pending.at) / d) * w}px`;
    }
    function paintPins() {
      pins.replaceChildren();
      const d = duration();
      if (!d) return;
      const w = timeline.clientWidth;
      draft.comments.forEach((c, i) => {
        if (c.at == null) return;
        const pin = button(`review-pin${c.end != null ? " is-range" : ""}`, "", `Comment ${i + 1}, ${place(c)}`);
        pin.style.left = `${(c.at / d) * w}px`;
        if (c.end != null) pin.style.width = `${Math.max(2, ((c.end - c.at) / d) * w)}px`;
        pin.addEventListener("pointerdown", (e) => e.stopPropagation());
        pin.addEventListener("click", () => { seek(c.at); focusComment(i); });
        pins.append(pin);
      });
    }

    // ------------------------------------------------ marks on the frame

    const ctx = canvas?.getContext("2d");
    function sizeCanvas() {
      if (!canvas) return;
      const r = player.getBoundingClientRect();
      const dpr = window.devicePixelRatio || 1;
      canvas.width = Math.round(r.width * dpr);
      canvas.height = Math.round(r.height * dpr);
      canvas.style.width = `${r.width}px`;
      canvas.style.height = `${r.height}px`;
      paintMark();
    }
    // The video's picture inside its box (letterboxed when their shapes differ), in CSS pixels.
    function picture() {
      const r = player.getBoundingClientRect();
      const vw = player.videoWidth || r.width;
      const vh = player.videoHeight || r.height;
      const scale = Math.min(r.width / vw, r.height / vh);
      const w = vw * scale;
      const h = vh * scale;
      return { r, x: (r.width - w) / 2, y: (r.height - h) / 2, w, h };
    }
    const css = (name) => getComputedStyle(root).getPropertyValue(name).trim();
    function strokeMark(c2, m, x0, y0, w, h, lw) {
      const x = x0 + (m.x / 1000) * w;
      const y = y0 + (m.y / 1000) * h;
      const mw = (m.w / 1000) * w;
      const mh = (m.h / 1000) * h;
      const draw = () => {
        c2.beginPath();
        if (m.shape === "point") c2.arc(x, y, lw * 4, 0, Math.PI * 2);
        else if (m.shape === "circle") c2.ellipse(x + mw / 2, y + mh / 2, Math.max(1, mw / 2), Math.max(1, mh / 2), 0, 0, Math.PI * 2);
        else c2.rect(x, y, mw, mh);
        c2.stroke();
      };
      // A light halo under the mark, so it reads on any frame.
      c2.lineWidth = lw * 2.2;
      c2.strokeStyle = css("--review-mark-halo") || "white";
      draw();
      c2.lineWidth = lw;
      c2.strokeStyle = css("--review-mark") || "red";
      draw();
    }
    function paintMark() {
      if (!ctx) return;
      ctx.clearRect(0, 0, canvas.width, canvas.height);
      if (!pending.mark) return;
      const dpr = window.devicePixelRatio || 1;
      const p = picture();
      ctx.save();
      ctx.scale(dpr, dpr);
      strokeMark(ctx, pending.mark, p.x, p.y, p.w, p.h, 2);
      ctx.restore();
    }
    function clearMark() {
      if (!pending.mark) return;
      pending.mark = null;
      paintMark();
      paintAbout();
    }
    if (canvas) {
      let from = null;
      const at = (e) => {
        const p = picture();
        const fx = (e.clientX - p.r.left - p.x) / p.w;
        const fy = (e.clientY - p.r.top - p.y) / p.h;
        return { fx: Math.min(1, Math.max(0, fx)), fy: Math.min(1, Math.max(0, fy)) };
      };
      const toMark = (a, b) => {
        const k = (v) => Math.round(v * 1000);
        if (shape === "point") return { shape, x: k(b.fx), y: k(b.fy), w: 0, h: 0 };
        const x = Math.min(a.fx, b.fx);
        const y = Math.min(a.fy, b.fy);
        return { shape, x: k(x), y: k(y), w: k(Math.abs(b.fx - a.fx)), h: k(Math.abs(b.fy - a.fy)) };
      };
      on(canvas, "pointerdown", (e) => {
        if (e.button !== 0 || playingCut) return;
        if (!player.paused) player.pause();
        canvas.setPointerCapture(e.pointerId);
        from = at(e);
        pending.mark = toMark(from, from);
        if (pending.end == null) pending.at = nowMs();
        paintMark();
      });
      on(canvas, "pointermove", (e) => {
        if (!from) return;
        pending.mark = toMark(from, at(e));
        paintMark();
      });
      on(canvas, "pointerup", (e) => {
        if (!from) return;
        const m = toMark(from, at(e));
        from = null;
        // A drag too small for a box or circle is a point.
        pending.mark = m.shape !== "point" && (m.w < 8 || m.h < 8) ? { shape: "point", x: m.x, y: m.y, w: 0, h: 0 } : m;
        paintMark();
        paintAbout();
        box.focus();
      });
      on(player, "loadeddata", sizeCanvas);
      on(player, "loadedmetadata", sizeCanvas);
      sizeCanvas();
    }

    // The frame with its mark drawn on it, as a JPEG for the agent: at most 1280 wide.
    function still(m) {
      const vw = player.videoWidth;
      const vh = player.videoHeight;
      if (!vw || !vh) return null;
      const scale = Math.min(1, 1280 / vw);
      const c = document.createElement("canvas");
      c.width = Math.round(vw * scale);
      c.height = Math.round(vh * scale);
      const c2 = c.getContext("2d");
      try {
        c2.drawImage(player, 0, 0, c.width, c.height);
        strokeMark(c2, m, 0, 0, c.width, c.height, Math.max(3, Math.round(c.width / 320)));
        return c.toDataURL("image/jpeg", 0.85);
      } catch { return null; }
    }

    // ------------------------------------------------ the comment being written

    function paintAbout() {
      about.replaceChildren();
      const where = pending.end != null ? `${time(pending.at)}–${time(pending.end)}`
        : pending.at != null ? time(pending.at) : time(nowMs());
      const lead = editing >= 0 ? `Editing comment ${editing + 1}` : "Comment at";
      about.append(el("span", "review-about-label", lead), el("span", "tag review-at", editing >= 0 ? place(draft.comments[editing]) : where));
      if (editing < 0 && pending.mark) about.append(el("span", "tag", { point: "Point", box: "Box", circle: "Circle" }[pending.mark.shape]));
      if (editing < 0 && (pending.end != null || pending.mark)) {
        const what = pending.mark ? `Remove ${pending.mark.shape}` : "Remove range";
        const clear = button("btn btn-ghost btn-sm review-clear", pending.mark && pending.end != null ? "Remove range and mark" : what);
        clear.addEventListener("click", resetPending);
        about.append(clear);
      }
      if (editing >= 0) {
        const cancel = button("btn btn-ghost btn-sm review-clear", "Cancel");
        cancel.addEventListener("click", () => { editing = -1; box.value = ""; paintAbout(); });
        about.append(cancel);
      }
    }
    function resetPending() {
      pending = { at: null, end: null, mark: null };
      paintRange();
      paintMark();
      paintAbout();
    }

    on(composer, "submit", (e) => {
      e.preventDefault();
      const text = box.value.trim();
      if (!text) { box.focus(); return; }
      if (editing >= 0) {
        draft.comments[editing].text = text;
        editing = -1;
      } else {
        const at = pending.at != null ? pending.at : nowMs();
        const c = { at, text };
        if (pending.end != null) c.end = pending.end;
        if (pending.mark) {
          c.mark = pending.mark;
          const s = still(pending.mark);
          if (s) c.still = s;
        }
        draft.comments.push(c);
        draft.comments.sort((a, b) => (a.at ?? -1) - (b.at ?? -1));
      }
      box.value = "";
      resetPending();
      save();
      paintAll();
    });
    on(box, "keydown", (e) => {
      if (e.key === "Enter" && !e.shiftKey && !e.isComposing) { e.preventDefault(); composer.requestSubmit(); }
      if (e.key === "Escape") { box.blur(); }
    });

    // ------------------------------------------------ the list

    function focusComment(i) {
      const li = list.children[i];
      if (!li) return;
      li.scrollIntoView({ block: "nearest", behavior: reduceMotion.matches ? "auto" : "smooth" });
      li.classList.add("is-current");
      setTimeout(() => li.classList.remove("is-current"), 1200);
    }
    function paintList() {
      list.replaceChildren();
      empty.hidden = draft.comments.length > 0;
      list.hidden = !draft.comments.length;
      draft.comments.forEach((c, i) => {
        const li = el("li", "review-item");
        const when = button("review-when", place(c), c.at == null ? undefined : `Go to ${place(c)}`);
        if (c.at == null) when.disabled = true;
        when.addEventListener("click", () => { seek(c.at); if (!player.paused) player.pause(); });
        const top = el("div", "review-item-top");
        top.append(when);
        if (c.mark) top.append(el("span", "tag", { point: "Point", box: "Box", circle: "Circle" }[c.mark.shape]));
        const actions = el("span", "review-item-actions");
        const edit = button("btn btn-ghost btn-sm", "Edit", `Edit comment ${i + 1}`);
        edit.addEventListener("click", () => { editing = i; box.value = c.text; paintAbout(); box.focus(); });
        const del = button("btn btn-ghost btn-sm", "Delete", `Delete comment ${i + 1}`);
        del.addEventListener("click", () => {
          const gone = draft.comments.splice(i, 1)[0];
          if (editing === i) { editing = -1; box.value = ""; }
          save();
          paintAll();
          undoLine(gone, i);
        });
        actions.append(edit, del);
        top.append(actions);
        li.append(top, el("p", "review-text", c.text));
        if (c.still) {
          const img = el("img", "review-still");
          img.src = c.still;
          img.alt = `The frame at ${time(c.at)}, marked`;
          li.append(img);
        }
        list.append(li);
      });
      paintSend();
    }
    function undoLine(gone, i) {
      say("info", "");
      status.replaceChildren(el("span", "", "Comment deleted."));
      const undo = button("btn btn-ghost btn-sm", "Undo");
      undo.addEventListener("click", () => {
        draft.comments.splice(i, 0, gone);
        status.hidden = true;
        save();
        paintAll();
      });
      status.append(" ", undo);
    }
    function save() {
      draft.note = note.value;
      if (!keepDraft(file, draft)) {
        say("warn", "This browser is out of room, so these comments are kept only while the page is open.");
      }
    }
    on(note, "input", save);

    // A line under the comments, always of its kind: ok, info, warn or bad.
    function say(kind, text) {
      status.hidden = false;
      status.className = `notice is-${kind} review-status`;
      status.setAttribute("role", kind === "ok" || kind === "info" ? "status" : "alert");
      status.textContent = text;
    }

    // ------------------------------------------------ sending

    const marked = () => draft.comments.filter((c) => c.mark).length;
    function paintSend() {
      const n = draft.comments.length;
      send.disabled = sending || !n || !canAsk;
      send.textContent = sending ? "Sending…" : n ? `Send review (${n})` : "Send review";
      const maxPictures = takes?.pictures?.max;
      if (!canAsk) say("warn", "You can read this page but not message its agent, so a review can't be sent from here.");
      else if (n && takes && takes.pictures && marked() > maxPictures) {
        say("info", `${session} takes ${maxPictures} pictures with one message, so the first ${maxPictures} marked frames go as pictures and the rest as places in words.`);
      }
    }
    async function loadState() {
      try {
        const res = await fetch(api, { credentials: "same-origin", cache: "no-store" });
        if (!res.ok) return;
        const s = await res.json();
        takes = s.takes || {};
        canAsk = s.canAsk !== false;
        paintSend();
        readRounds(s);
      } catch { /* sending says what's wrong */ }
    }
    on(send, "click", async () => {
      if (sending || !draft.comments.length) return;
      sending = true;
      status.hidden = true;
      paintSend();
      const max = takes?.pictures ? takes.pictures.max : 0;
      const images = [];
      const comments = draft.comments.map((c) => {
        const out = { text: c.text };
        if (c.at != null) out.at = c.at;
        if (c.end != null) out.end = c.end;
        if (c.mark) out.mark = c.mark;
        if (c.mark && c.still && images.length < max) {
          images.push({ data: c.still.split(",")[1] || "" });
          out.picture = images.length;
        }
        return out;
      });
      try {
        const res = await fetch(api, {
          method: "POST",
          credentials: "same-origin",
          headers: { "Content-Type": "application/json", "X-Pages-Chat": token },
          body: JSON.stringify({ text: note.value.trim(), review: { file, comments }, images }),
        });
        let v = {};
        try { v = await res.json(); } catch { /* empty */ }
        if (!res.ok) throw new Error(v.error || `Couldn't send it (${res.status})`);
        const n = comments.length;
        draft.comments = [];
        draft.note = "";
        note.value = "";
        keepDraft(file, draft);
        done(n, v.message && v.message.state === "waiting");
      } catch (e) {
        say("bad", `Not sent: ${e.message}`);
      } finally {
        sending = false;
        paintSend();
      }
    });
    // Sent: the comments and Send go, and the screen says what happened.
    function done(n, waiting) {
      for (const x of [composer, listHead, empty, list, note, sendRow, root.querySelector(".review-tool-row")]) if (x) x.hidden = true;
      say("ok", "");
      status.classList.add("review-done");
      status.replaceChildren(el("span", "", waiting
        ? `Review sent: ${n} ${n === 1 ? "comment" : "comments"}. It goes to ${session} as soon as it's free, and the reply comes in the chat.`
        : `Review sent to ${session}: ${n} ${n === 1 ? "comment" : "comments"}. The reply comes in the chat.`));
      const more = button("btn btn-ghost btn-sm", "Review again");
      more.addEventListener("click", () => {
        for (const x of [composer, listHead, note, sendRow, root.querySelector(".review-tool-row")]) if (x) x.hidden = false;
        status.hidden = true;
        paintAll();
      });
      status.append(" ", more);
    }

    // ------------------------------------------------ rounds and cuts

    const cutUrl = (hash) => `/_/history/${page.split("/").map(encodeURIComponent).join("/")}/cut/${hash}`;
    const earlier = (r) => !!(r.cut && cutNow && r.cut !== cutNow);
    const day = (at) => new Date(at).toLocaleDateString([], { day: "numeric", month: "short" });

    // The chat's state (as loaded here, or as the chat loads it again): this file's rounds, and its cut now.
    function readRounds(state) {
      if (!state || !Array.isArray(state.messages)) return;
      cutNow = (state.cuts && state.cuts[file]) || null;
      rounds = [];
      for (const m of state.messages) {
        if (!m.review || m.review.file !== file || m.state === "failed") continue;
        const n = m.review.round || (rounds.length ? rounds[rounds.length - 1].n + 1 : 1);
        rounds.push({ n, at: m.at, cut: m.review.cut || null, comments: m.review.comments || [], waiting: m.state === "waiting" });
      }
      paintRounds();
    }
    on(document, "pages:chat", (e) => readRounds(e.detail));

    function paintRounds() {
      const next = rounds.length ? rounds[rounds.length - 1].n + 1 : 1;
      listHead.textContent = rounds.length ? `Round ${next}` : "Comments";
      roundsHead.hidden = !rounds.length;
      const open = new Set([...roundsList.querySelectorAll("details[open]")].map((d) => d.dataset.round));
      const first = !roundsList.children.length;
      roundsList.replaceChildren();
      rounds.slice().reverse().forEach((r, i) => {
        const d = el("details", "review-round");
        d.dataset.round = String(r.n);
        d.open = first ? i === 0 : open.has(String(r.n));
        const sum = el("summary");
        const doneN = r.comments.filter((c) => c.done).length;
        const meta = r.waiting ? "waiting to send" : `sent ${day(r.at)}, ${doneN} of ${r.comments.length} done`;
        sum.append(el("span", "review-round-name", `Round ${r.n}`), el("span", "review-round-meta", meta));
        if (earlier(r)) sum.append(el("span", "tag", "Earlier cut"));
        d.append(sum);
        if (earlier(r)) {
          const play = button("btn btn-ghost btn-sm review-round-play", playingCut === r.cut ? "Playing this cut" : "Play this cut");
          play.disabled = playingCut === r.cut;
          play.addEventListener("click", () => playCut(r, 0));
          d.append(play);
        }
        const ol = el("ol", "review-list");
        r.comments.forEach((c, j) => {
          const li = el("li", `review-item${c.done ? " is-done" : ""}`);
          const top = el("div", "review-item-top");
          const when = button("review-when", place(c), c.at == null ? undefined : `Go to ${place(c)}, round ${r.n}`);
          if (c.at == null) when.disabled = true;
          when.addEventListener("click", () => goTo(r, c.at));
          top.append(el("span", "review-num", `${j + 1}.`), when);
          if (c.mark) top.append(el("span", "tag", { point: "Point", box: "Box", circle: "Circle" }[c.mark.shape]));
          if (c.done) top.append(el("span", "review-done-tag", "Done"));
          li.append(top, el("p", "review-text", c.text));
          ol.append(li);
        });
        d.append(ol);
        roundsList.append(d);
      });
      paintSend();
    }

    // A comment of round r: on its own cut, which may be an earlier one than the page has now.
    function goTo(r, at) {
      if (at == null) return;
      const want = earlier(r) ? r.cut : null;
      if (want !== playingCut) return playCut(earlier(r) ? r : null, at);
      seek(at);
      if (!player.paused) player.pause();
    }

    // Plays round r's earlier cut, or (r null) the page's own again, from `at`.
    function playCut(r, at) {
      playingCut = r ? r.cut : null;
      root.classList.toggle("is-old-cut", !!r);
      resetPending();
      seekOnLoad = at || 0;
      player.src = r ? cutUrl(r.cut) : pageSrc;
      player.load();
      cutNote.hidden = !r;
      if (r) {
        cutNote.replaceChildren(el("span", "", `Playing the earlier cut that round ${r.n} was about. New comments go on the cut the page has now.`));
        const back = button("btn btn-ghost btn-sm", "Back to the current cut");
        back.addEventListener("click", () => playCut(null, 0));
        cutNote.append(back);
      }
      loadWave(player.src);
      paintRounds();
    }
    on(player, "error", () => {
      if (!playingCut) return;
      playCut(null, 0);
      say("warn", "That earlier cut isn't kept any more. The page's history keeps files up to 50 MB.");
    });

    // ------------------------------------------------ the waveform

    let peaks = null;
    let waveSrc = "";
    async function loadWave(src) {
      if (!wave) return;
      waveSrc = src;
      peaks = null;
      paintWave();
      const Offline = window.OfflineAudioContext || window.webkitOfflineAudioContext;
      if (!Offline) return;
      try {
        const res = await fetch(src, { credentials: "same-origin" });
        // A long recording would take more memory to draw than it's worth.
        if (!res.ok || Number(res.headers.get("Content-Length") || 0) > 80e6) return;
        const audio = await new Offline(1, 1, 44100).decodeAudioData(await res.arrayBuffer());
        const n = 1000;
        const out = new Float32Array(n);
        for (let ch = 0; ch < audio.numberOfChannels; ch++) {
          const data = audio.getChannelData(ch);
          const per = data.length / n;
          for (let i = 0; i < n; i++) {
            let top = out[i];
            for (let k = Math.floor(i * per), end = Math.floor((i + 1) * per); k < end; k++) {
              const v = Math.abs(data[k]);
              if (v > top) top = v;
            }
            out[i] = top;
          }
        }
        const max = out.reduce((a, b) => Math.max(a, b), 0) || 1;
        if (waveSrc !== src) return;
        peaks = out.map((v) => v / max);
        paintWave();
      } catch { /* no waveform: the timeline works without one */ }
    }
    function paintWave() {
      if (!wave) return;
      const dpr = window.devicePixelRatio || 1;
      const w = timeline.clientWidth;
      const h = timeline.clientHeight;
      wave.width = Math.round(w * dpr);
      wave.height = Math.round(h * dpr);
      const c2 = wave.getContext("2d");
      c2.clearRect(0, 0, wave.width, wave.height);
      timeline.dataset.wave = peaks && w ? "ready" : "";
      if (!peaks || !w) return;
      c2.scale(dpr, dpr);
      c2.fillStyle = css("--review-wave") || "gray";
      const bar = 2;
      const gap = 1;
      for (let x = 0; x < w; x += bar + gap) {
        const from = Math.floor((x / w) * peaks.length);
        const to = Math.max(from + 1, Math.floor(((x + bar) / w) * peaks.length));
        let v = 0;
        for (let i = from; i < to && i < peaks.length; i++) v = Math.max(v, peaks[i]);
        const bh = Math.max(1, v * (h - 8));
        c2.fillRect(x, (h - bh) / 2, bar, bh);
      }
    }

    // ------------------------------------------------ keys

    on(document, "keydown", (e) => {
      const t = e.target;
      if (e.metaKey || e.ctrlKey || e.altKey) return;
      if (t && (t.closest("textarea, input, select, [contenteditable]") || t.closest(".chat, #chat, .chat-panel"))) return;
      const step = 1000 / 30;
      switch (e.key) {
        case " ": case "k": case "K":
          e.preventDefault();
          if (e.key === " " && !player.paused) player.pause();
          else if (e.key === " ") player.play();
          else player.pause();
          break;
        case "j": case "J": seek(nowMs() - 5000); break;
        case "l": case "L": seek(nowMs() + 5000); break;
        case ",": player.pause(); seek(nowMs() - step); break;
        case ".": player.pause(); seek(nowMs() + step); break;
        case "i": case "I": if (playingCut) return; pending.at = nowMs(); if (pending.end != null && pending.end <= pending.at) pending.end = null; paintRange(); paintAbout(); break;
        case "o": case "O": if (playingCut) return; if (pending.at == null) pending.at = 0; if (nowMs() > pending.at) { pending.end = nowMs(); paintRange(); paintAbout(); } break;
        case "c": case "C": if (playingCut) return; e.preventDefault(); player.pause(); if (pending.at == null) pending.at = nowMs(); paintAbout(); box.focus(); break;
        case "Escape": if (pending.end != null || pending.mark) resetPending(); break;
        default: return;
      }
    });

    function paintAll() {
      paintHead();
      paintRange();
      paintPins();
      paintList();
      paintAbout();
    }
    paintAll();
    loadState();
    loadWave(player.src);

    return {
      file,
      root,
      seek: (ms) => { seek(ms); if (!player.paused) player.pause(); },
      teardown() {
        if (frame) cancelAnimationFrame(frame);
        player.pause();
        for (const c of cleanups) c();
        cleanups = [];
        root.remove();
      },
    };
  }
})();
