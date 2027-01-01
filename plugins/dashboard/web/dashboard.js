// In Fleetlayer for Chrome's side panel (body.framed, src/panel.rs), this page's own requests say so, so what they
// bring back (live updates, a re-drawn prompt) is laid out for the panel too, without the controls it leaves out.
if (document.body.classList.contains("framed")) {
  const own = window.fetch.bind(window);
  window.fetch = (input, init = {}) => {
    const u = new URL(input instanceof Request ? input.url : String(input), location.href);
    if (u.origin !== location.origin) return own(input, init);
    const headers = new Headers(init.headers || (input instanceof Request ? input.headers : undefined));
    headers.set("X-Fleetlayer-Panel", "1");
    return own(input, { ...init, headers });
  };
}

// A page left open across a deploy (web.rs ASSETS_VERSION): every answer says which build of the stylesheet and script
// the dashboard serves, and once that isn't this page's, its live updates would bring new markup into old styles and
// an old script (Nathan, 10 Dec 2026: the filter bar fell apart in a window opened before the filter box shipped). So
// the page reloads, at the first quiet moment: nothing focused to type in, nothing typed and not sent, nothing being
// sent. Until then it keeps working as it is.
(() => {
  const mine = document.body.dataset.assets;
  if (!mine) return;
  let stale = false;
  const own = window.fetch.bind(window);
  window.fetch = async (input, init) => {
    const res = await own(input, init);
    const theirs = res.headers.get("x-fleetlayer-assets");
    if (theirs && theirs !== mine && !stale) {
      stale = true;
      // Once a minute for the same build at most: a reload that still meets another build (two dashboards behind one
      // address, mid-deploy) mustn't become a loop.
      const KEY = "fleetlayer-assets-reload";
      let last = {};
      try { last = JSON.parse(sessionStorage.getItem(KEY) || "{}"); } catch { /* none kept */ }
      if (last.build !== theirs || Date.now() - (last.at || 0) > 60000) {
        reloadWhenQuiet(() => { try { sessionStorage.setItem(KEY, JSON.stringify({ build: theirs, at: Date.now() })); } catch { /* private mode */ } });
      }
    }
    return res;
  };
  const typing = (e) => e && (e.isContentEditable || /^(TEXTAREA|SELECT)$/.test(e.tagName)
    || (e.tagName === "INPUT" && !/^(button|submit|reset|checkbox|radio|hidden)$/.test(e.type)));
  const quiet = () => {
    if (document.hidden === false && typing(document.activeElement)) return false;
    if (document.querySelector(".is-busy, .is-sending, dialog[open]")) return false;
    // Words typed and not sent, anywhere on the page (a search box's words come back from the address).
    return ![...document.querySelectorAll("textarea, input:not([type]), input[type=text]")]
      .some((f) => f.value.trim() !== "" && f.value !== f.defaultValue);
  };
  function reloadWhenQuiet(before) {
    if (quiet()) {
      before();
      location.reload();
    } else setTimeout(() => reloadWhenQuiet(before), 2000);
  }
})();

// Signed out while on a page. The session usually outlives restarts and slides with use, but it can still lapse (a tab
// left for more than 12 hours, 14 days since the passkey). Then whatever finds out (an answer, a message, the live
// view's read) calls `signin.lost`: everything typed on the page is kept in this browser, with which Send was pressed,
// and the page goes through sign-in and back. While the sign-in service still has the person signed in, that's a
// bounce of a second or two; back on the page, the text is put back, and an answer whose Send was pressed is sent
// again if the bounce was quick and its question hasn't changed (the server refused it only because the session was
// gone, so nothing was taken; anything slower, or a changed question, comes back with "press Send" instead). One
// automatic trip per five minutes: a second loss within that, or a trip that needed a passkey and was left, shows
// "You're signed out" with a link to sign in again, which comes back to the same page with the text restored. What's
// kept is dropped once it's put back, after a day, and on Sign out.
const signin = (() => {
  const KEEP = "fleetlayer-signin-keep";
  const TRIP = "fleetlayer-signin-trip";
  const QUIET = 5 * 60000;
  const STALE = 24 * 3600000;
  // A trip back within this was a bounce nobody saw: an answer whose Send was pressed goes again on its own.
  const BOUNCE = 2 * 60000;
  const get = (k) => { try { return localStorage.getItem(k); } catch { return null; } };
  const set = (k, v) => { try { localStorage.setItem(k, v); } catch { /* private mode */ } };
  const drop = (k) => { try { localStorage.removeItem(k); } catch { /* private mode */ } };
  const url = () => `/_/login?next=${encodeURIComponent(location.pathname + location.search)}`;
  const kept = (f) => f.method === "post" && !f.matches('form[action="/_/logout"]');
  const typed = (el) => el.name && el.name !== "csrf" && !el.disabled
    && (el.matches("textarea, input[type=text], input:not([type])") || el.matches("input[type=radio], input[type=checkbox]"));

  // `pressed`: the form whose Send found the session gone, with the button pressed and any text it had already taken
  // out of its box (the message box empties as it sends).
  const save = (pressed) => {
    const fields = [];
    document.querySelectorAll("form").forEach((f) => {
      if (!kept(f)) return;
      const action = f.getAttribute("action");
      [...f.elements].filter(typed).forEach((el) => {
        if (el.type === "radio" || el.type === "checkbox") {
          if (el.checked) fields.push({ action, name: el.name, value: el.value, checked: true });
        } else if (el.value) {
          fields.push({ action, name: el.name, value: el.value });
        }
      });
    });
    let press = null;
    if (pressed && pressed.form) {
      const f = pressed.form;
      const action = f.getAttribute("action");
      if (pressed.text) {
        const box = f.querySelector("textarea");
        if (box && !fields.some((x) => x.action === action && x.name === box.name)) fields.push({ action, name: box.name, value: pressed.text });
      }
      // The question as the page showed it (its version, the prompt): sent again only to that same question.
      const guard = [...f.querySelectorAll("input[type=hidden]")].filter((el) => el.name !== "csrf").map((el) => [el.name, el.value]);
      const b = pressed.submitter;
      press = { action, guard, submitter: b && b.name ? { name: b.name, value: b.value } : null, resend: Boolean(pressed.resend) };
    }
    if (fields.length || press) set(KEEP, JSON.stringify({ path: location.pathname, at: Date.now(), fields, press }));
  };

  let shown = null;
  let lastPressed = null;
  const notice = () => {
    if (shown) return;
    const wrap = document.createElement("div");
    wrap.className = "signed-out-wrap";
    const box = document.createElement("div");
    box.className = "notice is-warn signed-out";
    box.setAttribute("role", "alert");
    const p = document.createElement("p");
    p.className = "notice-text";
    const b = document.createElement("strong");
    b.textContent = "You're signed out.";
    p.append(b, " What you typed is kept and comes back after you sign in.");
    const a = document.createElement("a");
    a.className = "btn btn-primary btn-sm";
    a.href = url();
    a.textContent = "Sign in again";
    // Signing in on purpose may take a passkey: what was pressed comes back to be sent by hand.
    a.addEventListener("click", () => { save(lastPressed && { ...lastPressed, resend: false }); drop(TRIP); });
    box.append(p, a);
    wrap.append(box);
    const main = document.getElementById("main");
    if (main) main.prepend(wrap); else document.body.prepend(wrap);
    shown = wrap;
  };

  // Whether a response says the session is gone.
  const out = (res) => res.status === 401 || res.redirected;

  const lost = (pressed) => {
    if (pressed) lastPressed = pressed;
    save(pressed || lastPressed);
    const last = Number(get(TRIP) || 0);
    if (Date.now() - last < QUIET) { notice(); return "notice"; }
    set(TRIP, String(Date.now()));
    location.assign(url());
    return "trip";
  };

  // Back on the page: put the text back, then send again what may go again.
  const restore = () => {
    let k;
    try { k = JSON.parse(get(KEEP) || "null"); } catch { k = null; }
    if (!k) return;
    if (Date.now() - k.at > STALE) { drop(KEEP); return; }
    if (k.path !== location.pathname) return;
    drop(KEEP);
    const forms = (action) => [...document.querySelectorAll("form")].filter((f) => kept(f) && f.getAttribute("action") === action);
    for (const x of k.fields || []) {
      for (const f of forms(x.action)) {
        const els = [...f.elements].filter((el) => el.name === x.name && typed(el));
        for (const el of els) {
          if (x.checked) { if (el.value === x.value && !el.checked) { el.checked = true; el.dispatchEvent(new Event("change", { bubbles: true })); } }
          else if (!el.value) { el.value = x.value; el.dispatchEvent(new Event("input", { bubbles: true })); }
        }
      }
    }
    const p = k.press;
    if (!p) return;
    const f = forms(p.action)[0];
    if (!f) return;
    const same = (p.guard || []).every(([n, v]) => { const el = f.querySelector(`input[type=hidden][name="${CSS.escape(n)}"]`); return el && el.value === v; });
    const submitter = p.submitter
      ? [...f.querySelectorAll("button")].find((b) => b.name === p.submitter.name && b.value === p.submitter.value)
      : f.querySelector('button[type="submit"]:not([formaction])');
    if (p.resend && same && Date.now() - k.at < BOUNCE && submitter && !submitter.disabled) {
      f.requestSubmit(submitter);
      return;
    }
    const note = f.closest(".chat-prompt")?.querySelector(".prompt-note") || f.querySelector(".composer-note");
    if (note) {
      note.textContent = same ? "Restored after signing in again: press Send." : "Restored after signing in again. The question changed: check it, then press Send.";
      note.classList.remove("is-bad");
    }
  };

  const forget = () => { drop(KEEP); drop(TRIP); };
  return { lost, out, restore, forget, notice };
})();

// Swaps in fresh HTML but keeps the question cards ([data-keep]) the person is filling in or sending, or has the
// focus in, when the fresh HTML still has them (sc-10503): the live view mustn't wipe a half-written answer, and a new
// card arriving mustn't take the cursor out of the one being typed in. A kept fold (a <details> with data-keep, such
// as the form that moves sessions to another model) is kept while it's open, ticks and all (Nathan, 8 Dec 2026: it
// closed itself every time the page refreshed).
// Needs you, in the page (Nathan, 9 Dec: clicking a row was "incredibly slow and annoying"). Every item's card comes
// with the page, so a click on a row, a filter or the next item after an answer only shows another card: no request.
// The live view (one fetch per change, told by the stream) keeps the list current, and `todoApply` puts the person's
// place, filter and the answers still on their way back on it each time. The address is the source of truth: `?item=`
// (never lost: "absolutely never ever let that happen"), `?kind=` and `?where=`.
const todoOn = () => location.pathname === "/needs-you";
const todoKeyOf = (a) => new URL(a.getAttribute("href"), location.href).searchParams.get("item");
// The item each row opens, in the list's order, in `root` (the page, or fresh HTML not yet swapped in).
const todoKeys = (root) => [...root.querySelectorAll("a.todo-row")].map(todoKeyOf);
const todoInAddress = () => (todoOn() ? new URLSearchParams(location.search).get("item") : null);
// Opened without ?item= (the first shows), the place is held here instead, so the list stays the list on a phone.
let todoHeld = null;
const todoItem = () => {
  if (!todoOn()) return null;
  if (todoInAddress()) return todoInAddress();
  if (!todoHeld) {
    const open = document.querySelector("a.todo-row[aria-current]");
    if (open) todoHeld = todoKeyOf(open);
  }
  return todoHeld;
};
// Answered here, their posts on the way: hidden at once, and kept hidden by every refresh until they're gone.
const todoGoing = new Set();
// Where to go when `item` has left the list: the next one below it in the list as it was (`before`), else the nearest
// above, never back to the first; null when nothing is left.
const todoNext = (item, before, now) => {
  const i = before.indexOf(item);
  if (i < 0) return now[0] ?? null;
  return before.slice(i + 1).find((k) => now.includes(k)) ?? before.slice(0, i).reverse().find((k) => now.includes(k)) ?? null;
};
const todoSet = (changes) => {
  const u = new URL(location.href);
  for (const [k, v] of Object.entries(changes)) {
    if (v) u.searchParams.set(k, v);
    else u.searchParams.delete(k);
  }
  history.replaceState(history.state, "", u.pathname + u.search);
};
const todoGo = (item) => {
  if (!todoInAddress()) { todoHeld = item; return; }
  todoSet({ item });
};
// The filter: a kind, and where the person is. A narrow screen with none chosen hides what needs the desk (Nathan,
// 8 Dec: a few spare minutes on the phone), and says so in the address.
const TODO_DESK = ["desk", "touch-id", "browser"];
const todoFilter = () => {
  const p = new URLSearchParams(location.search);
  return { view: p.get("view") === "done" ? "done" : "waiting", kind: p.get("kind") || "all", where: p.get("where") || "all", q: (p.get("q") || "").toLowerCase().split(/\s+/).filter(Boolean) };
};
const todoShows = (row, f) => {
  if (todoGoing.has(todoKeyOf(row))) return false;
  // Waiting or Done (Nathan, 10 Dec); words in the filter box look through both, Done's after.
  const done = row.dataset.view === "done";
  if (!f.q?.length && done !== (f.view === "done")) return false;
  if (f.kind !== "all" && row.dataset.kind !== f.kind) return false;
  if (done) return !f.q?.length || f.q.every((w) => (row.dataset.find || "").includes(w));
  // The filter box: every word somewhere in what it asks, who asked or its title.
  if (f.q?.length && !f.q.every((w) => (row.dataset.find || "").includes(w))) return false;
  const desk = (row.dataset.needs || "").split(" ").some((n) => TODO_DESK.includes(n));
  return f.where === "away" ? !desk : f.where === "desk" ? desk : true;
};
// Puts the place, the filter and the answers on their way on the page as it is now.
const todoApply = () => {
  const box = document.querySelector(".todo");
  if (!todoOn() || !box) return;
  const f = todoFilter();
  const rows = [...box.querySelectorAll("a.todo-row")];
  const shown = rows.filter((r) => todoShows(r, f));
  rows.forEach((r) => { r.hidden = !shown.includes(r); });
  let item = todoItem();
  if (!shown.some((r) => todoKeyOf(r) === item)) {
    const keys = rows.map(todoKeyOf);
    item = todoNext(item, keys, shown.map(todoKeyOf)) ?? null;
    if (todoInAddress()) todoSet({ item });
    todoHeld = item;
  }
  rows.forEach((r) => { if (todoKeyOf(r) === item) r.setAttribute("aria-current", "true"); else r.removeAttribute("aria-current"); });
  box.querySelectorAll(".todo-item").forEach((d) => { d.hidden = d.dataset.item !== item; });
  box.classList.toggle("has-sel", Boolean(todoInAddress()) && Boolean(item));
  const none = box.querySelector(".todo-none");
  if (none) {
    none.hidden = shown.length > 0;
    const waiting = rows.some((r) => r.dataset.view !== "done" && !todoGoing.has(todoKeyOf(r)));
    const caughtUp = !f.q.length && f.view === "waiting" && !waiting;
    // The whole empty state with nothing waiting; only its line otherwise (Nathan, 10 Dec 2026).
    box.classList.toggle("is-caught-up", caughtUp);
    const title = none.querySelector(".todo-none-title") || none;
    title.textContent = f.q.length ? "Nothing matches" : caughtUp ? none.dataset.caughtUp || "All caught up" : "Nothing here";
  }
  document.querySelectorAll(".todo-filters [data-kind]").forEach((a) => {
    const kind = a.dataset.kind;
    if (kind === f.kind) a.setAttribute("aria-current", "page"); else a.removeAttribute("aria-current");
    const n = rows.filter((r) => todoShows(r, { ...f, kind })).length;
    const c = a.querySelector(".seg-count");
    if (c) c.textContent = String(n);
  });
  document.querySelectorAll(".todo-filters [data-where]").forEach((a) => {
    if (a.dataset.where === f.where) a.setAttribute("aria-current", "page"); else a.removeAttribute("aria-current");
  });
  // Where you are says nothing about what's done.
  const where = document.querySelector('.todo-filters nav[aria-label="Where you are"]');
  if (where) where.hidden = f.view === "done";
  document.querySelectorAll(".todo-filters [data-view]").forEach((a) => {
    if (a.dataset.view === f.view) a.setAttribute("aria-current", "page"); else a.removeAttribute("aria-current");
    const c = a.querySelector(".seg-count");
    if (c) c.textContent = String(rows.filter((r) => r.dataset.view !== "done" && todoShows(r, { ...f, view: "waiting", kind: "all", q: [] })).length);
  });
};
// The open item's box, ready to type in.
const todoReady = () => document.querySelector(".todo-item:not([hidden]) textarea, .todo-item:not([hidden]) input[type=text]")?.focus({ preventScroll: true });
// Beside the card (not on a phone, where the card takes the screen), the open row in view: scrolled to only when it
// isn't, never a jump (Nathan, 9 Dec: after Send, the list went back to the top and the next row out of sight).
const todoReveal = () => {
  if (window.matchMedia("(max-width: 48rem)").matches) return;
  document.querySelector("a.todo-row[aria-current]:not([hidden])")?.scrollIntoView({ block: "nearest" });
};
// Opens `item` (chosen: it goes in the address, and on a phone the card takes the screen).
const todoSelect = (item, chosen) => {
  if (chosen) todoSet({ item }); else todoGo(item);
  todoHeld = item;
  todoApply();
};
// Once an answer to `item` is taken (`gone`: it leaves the list, hidden until the live view drops it) or words to it
// are: the next one the filter shows opens, below it, else above, its box ready to type in; nothing left, "All caught
// up" (Nathan, 9 Dec: never a blank pane, never the first).
const todoOnward = (gone, item) => {
  const was = item ?? todoItem();
  // Not the open one (they chose another while it went): it only leaves the list.
  if (was !== todoItem()) {
    if (gone) todoGoing.add(was);
    todoApply();
    return was;
  }
  const f = todoFilter();
  const rows = [...document.querySelectorAll("a.todo-row")];
  const keys = rows.map(todoKeyOf);
  if (gone) todoGoing.add(was);
  const next = todoNext(was, keys, rows.filter((r) => todoShows(r, f) && todoKeyOf(r) !== was).map(todoKeyOf));
  if (!next && !gone) return was;
  todoSelect(next, Boolean(todoInAddress()));
  todoReveal();
  todoReady();
  return was;
};
// A decision that wasn't taken: its item, open, with why.
const todoBack = (item, words) => {
  todoGoing.delete(item);
  todoSelect(item, Boolean(todoInAddress()));
  const pane = [...document.querySelectorAll(".todo-item")].find((d) => d.dataset.item === item);
  let say = pane?.querySelector(".prompt-note, .todo-say-note, .todo-error");
  if (pane && !say) {
    say = document.createElement("p");
    say.className = "todo-error";
    say.setAttribute("role", "alert");
    pane.append(say);
  }
  if (say) { say.textContent = words; say.classList.add("is-bad"); }
};
if (todoOn()) {
  // A link to one item opens it, wherever it's done.
  const asked = new URLSearchParams(location.search);
  if (window.matchMedia("(max-width: 48rem)").matches && !asked.has("where") && !asked.has("item")) todoSet({ where: "away" });
  todoItem();
  todoApply();
  todoReveal();
  document.addEventListener("click", (e) => {
    if (e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
    const row = e.target.closest?.("a.todo-row");
    if (row) {
      e.preventDefault();
      todoSelect(todoKeyOf(row), true);
      if (window.matchMedia("(max-width: 48rem)").matches) window.scrollTo(0, 0);
      return;
    }
    const seg = e.target.closest?.(".todo-filters a");
    if (seg) {
      e.preventDefault();
      if (seg.dataset.view) todoSet({ view: seg.dataset.view === "done" ? "done" : null, item: null });
      if (seg.dataset.kind) todoSet({ kind: seg.dataset.kind === "all" ? null : seg.dataset.kind });
      if (seg.dataset.where) todoSet({ where: seg.dataset.where === "all" && !window.matchMedia("(max-width: 48rem)").matches ? null : seg.dataset.where });
      todoApply();
      return;
    }
    if (e.target.closest?.("a.todo-back")) {
      e.preventDefault();
      todoSet({ item: null });
      todoApply();
    }
  });
  // The filter box narrows the list as he types, with no request; the open item stays open while it still matches.
  document.addEventListener("input", (e) => {
    if (!e.target.matches?.(".todo-find input")) return;
    todoSet({ q: e.target.value.trim() || null });
    todoApply();
    todoReveal();
  });
  document.addEventListener("keydown", (e) => {
    const box = document.querySelector(".todo-find input");
    if (!box) return;
    if (e.target === box && e.key === "Escape") {
      e.preventDefault();
      if (box.value) { box.value = ""; todoSet({ q: null }); todoApply(); todoReveal(); } else box.blur();
      return;
    }
    // `/` anywhere but a box he's typing in comes to the filter.
    const typing = e.target.closest?.("input, textarea, select, [contenteditable]");
    if (e.key === "/" && !typing && !e.metaKey && !e.ctrlKey && !e.altKey) {
      e.preventDefault();
      box.focus();
      box.select();
    }
  });
}

// What a person has typed or chosen in a question card, and the draft kept of it in this browser (sc-12196), by the
// question whatever its version (`data-form`), so a reload, a new version or a lost connection never loses it. Cleared
// when the answer goes; sign-out clears every draft.
const qDraftKey = (card) => card?.dataset.form && `fleetlayer-draft:q:${card.dataset.form}`;
function qWords(card) {
  return [...card.querySelectorAll("textarea")].some((t) => t.value.trim());
}
function qSaveDraft(card) {
  const key = qDraftKey(card);
  if (!key) return;
  const text = {};
  card.querySelectorAll("textarea[name]").forEach((t) => { if (t.value.trim()) text[t.name] = t.value; });
  const picked = [...card.querySelectorAll("input:checked")].map((i) => `${i.name}=${i.value}`);
  try {
    const was = JSON.parse(localStorage.getItem(key) || "null");
    if (Object.keys(text).length) localStorage.setItem(key, JSON.stringify({ text, picked, at: Date.now(), ...(was?.withdrawn ? { withdrawn: was.withdrawn } : {}) }));
    else localStorage.removeItem(key);
  } catch { /* private mode */ }
}
function qRestoreDraft(card) {
  const key = qDraftKey(card);
  if (!key || qWords(card)) return false;
  let d = null;
  try { d = JSON.parse(localStorage.getItem(key) || "null"); } catch { /* none */ }
  if (!d || !d.text) return false;
  let any = false;
  for (const [name, value] of Object.entries(d.text)) {
    const t = card.querySelector(`textarea[name="${CSS.escape(name)}"]`);
    if (t && !t.value) { t.value = value; any = true; }
  }
  for (const pick of d.picked || []) {
    const [name, value] = pick.split("=");
    const i = card.querySelector(`input[name="${CSS.escape(name)}"][value="${CSS.escape(value || "")}"]`);
    if (i) i.checked = true;
  }
  return any;
}
const qClearDraft = (card) => { const key = qDraftKey(card); if (key) try { localStorage.removeItem(key); } catch { /* private mode */ } };
// His answer as words to send or copy: each question and what he gave it.
function qAnswerText(card) {
  const parts = [];
  card.querySelectorAll("fieldset[data-q]").forEach((q) => {
    const asked = q.querySelector(".prompt-q")?.textContent.trim() || "";
    const picked = [...q.querySelectorAll("input:checked")].map((i) => i.closest("label")?.querySelector(".prompt-label")?.textContent.trim()).filter(Boolean);
    const own = [...q.querySelectorAll("textarea")].map((t) => t.value.trim()).filter(Boolean);
    const said = [...picked, ...own].join("\n");
    if (said) parts.push(asked ? `${asked}\n${said}` : said);
  });
  const title = card.querySelector(".prompt-head")?.textContent.trim();
  return `${title ? `My answer to "${title}", which you withdrew` : "My answer to the question you withdrew"}:\n\n${parts.join("\n\n")}`;
}
// The card of a question withdrawn under him: his words stay, its own Send and Dismiss go (the question is gone), and
// in their place what he can do with them: send them to the session as a message, copy them, or let them go.
function qWithdrawn(card, kept = false) {
  if (card.classList.contains("is-withdrawn")) return;
  // The card as it was asked, with the draft, so it's back after a reload until he sends, copies away or discards it
  // (a week since he last typed in it at most).
  if (!kept) {
    qSaveDraft(card);
    const key = qDraftKey(card);
    try {
      const d = key && JSON.parse(localStorage.getItem(key) || "null");
      if (d) localStorage.setItem(key, JSON.stringify({ ...d, withdrawn: { html: card.outerHTML, at: Date.now() } }));
    } catch { /* private mode */ }
  }
  card.classList.add("is-withdrawn");
  card.dataset.keep = `withdrawn:${card.dataset.keep}`;
  card.dataset.dirty = "1";
  const f = card.querySelector("form");
  if (f) {
    f.classList.remove("q-answer");
    f.removeAttribute("action");
    f.querySelectorAll('button[type="submit"]').forEach((b) => b.remove());
    f.querySelector(".prompt-send")?.remove();
  }
  // Nothing to answer any more, so nothing about answering (an ended session's "answering resumes it").
  card.querySelectorAll(".q-ended").forEach((n) => n.remove());
  // His choices can't be sent any more: shown as made, not as live; his words stay his to tidy before sending them.
  card.querySelectorAll('input[type="radio"], input[type="checkbox"]').forEach((i) => { i.disabled = true; });
  const asker = card.dataset.asker || "The session";
  // The notice under the title, the first thing he reads (as the phone shows it).
  let note = card.querySelector(".q-withdrawn-note");
  if (!note) {
    note = document.createElement("div");
    note.className = "notice is-warn q-withdrawn-note";
    note.setAttribute("role", "status");
    note.innerHTML = '<p class="notice-text"></p>';
    (card.querySelector(".prompt-head") || card.firstElementChild)?.after(note);
  }
  note.hidden = false;
  note.querySelector(".notice-text").textContent = `${asker} withdrew this question. Your answer is still here.`;
  const bar = document.createElement("div");
  bar.className = "q-withdrawn";
  const actions = document.createElement("div");
  actions.className = "q-withdrawn-actions";
  const button = (cls, attr, words) => {
    const b = document.createElement("button");
    b.type = "button";
    b.className = `btn btn-sm ${cls}`;
    b.setAttribute(attr, "");
    b.textContent = words;
    return b;
  };
  actions.append(
    button("btn-primary", "data-w-send", `Send it to ${asker} as a message`),
    button("", "data-w-copy", "Copy"),
    button("btn-ghost", "data-w-discard", "Discard"),
  );
  const said = document.createElement("p");
  said.className = "q-withdrawn-said";
  said.setAttribute("aria-live", "polite");
  bar.append(actions, said);
  card.append(bar);
}

// After a reload: the cards of questions withdrawn under him, with his words, where they were (Needs you; a session's
// page for its own questions), unless the question is back.
const Q_WITHDRAWN_DAYS = 7; // and every draft's
function qBringBack() {
  const pane = document.querySelector(".todo-pane");
  const forms = document.getElementById("chat-forms");
  let keys = [];
  try { keys = Object.keys(localStorage).filter((k) => k.startsWith("fleetlayer-draft:q:")); } catch { return; }
  for (const key of keys) {
    let d = null;
    try { d = JSON.parse(localStorage.getItem(key) || "null"); } catch { /* none */ }
    // A draft (and so a withdrawn card) lasts a week since it was last typed in, as on the phone.
    if (Date.now() - (d?.at || d?.withdrawn?.at || 0) > Q_WITHDRAWN_DAYS * 86_400_000) { localStorage.removeItem(key); continue; }
    const w = d?.withdrawn;
    if (!w?.html) continue;
    const holder = document.createElement("div");
    holder.innerHTML = w.html;
    const card = holder.firstElementChild;
    if (!card?.matches(".q-form") || !card.dataset.form) continue;
    if ([...document.querySelectorAll(".q-form[data-form]")].some((n) => n.dataset.form === card.dataset.form)) continue;
    // A session's page shows only its own session's.
    const home = pane || (card.dataset.say && document.querySelector(`form[action="${CSS.escape(card.dataset.say)}"]`) ? forms : null);
    if (!home) continue;
    card.dataset.drafted = "1";
    qRestoreDraft(card);
    qWithdrawn(card, true);
    home.prepend(card);
    card.querySelectorAll("textarea").forEach((t) => { if (t.value) { t.style.height = "auto"; t.style.height = `${t.scrollHeight + 2}px`; } });
  }
}

// A time the server wrote in UTC (`time[data-clock]`, the status line's "back at 12:00", sc-12808), shown on the
// viewer's own clock, with the day when it isn't today.
const clockToday = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" });
const clockDay = new Intl.DateTimeFormat(undefined, { weekday: "short", hour: "numeric", minute: "2-digit" });
const clockFull = new Intl.DateTimeFormat(undefined, { dateStyle: "full", timeStyle: "short" });
function clocks(root) {
  const today = new Date().toDateString();
  root.querySelectorAll("time[data-clock]").forEach((t) => {
    const d = new Date(t.getAttribute("datetime"));
    if (Number.isNaN(d.getTime())) return;
    // One unbreakable piece: a narrow card broke "Tue / 9:00 PM" across lines (sc-13059).
    t.textContent = (d.toDateString() === today ? clockToday : clockDay).format(d).replace(/\s/g, "\u00a0");
    t.title = clockFull.format(d);
  });
}
clocks(document);

// Needs you's usage-limit card (todo/limits.rs): a machine's tick shows whether all, some or none of its sessions are.
function limitsSync(root) {
  const forms = root.matches?.("form.todo-limits-list") ? [root] : root.querySelectorAll("form.todo-limits-list");
  for (const f of forms) {
    for (const m of f.querySelectorAll("input[data-machine]")) {
      const here = [...f.querySelectorAll("input[data-session]")].filter((x) => x.dataset.node === m.dataset.machine);
      const on = here.filter((x) => x.checked).length;
      m.checked = here.length > 0 && on === here.length;
      m.indeterminate = on > 0 && on < here.length;
    }
  }
}
limitsSync(document);

function swapKeeping(target, html) {
  const kept = new Map();
  const active = document.activeElement;
  target.querySelectorAll("[data-keep]").forEach((el) => {
    // `data-keep-always`: shown once and never again (a new key), so it stays until the person leaves the page.
    if (el.dataset.dirty || el.open || el.dataset.keepAlways !== undefined || el.querySelector(".is-sending") || el.contains(active)) kept.set(el.dataset.keep, el);
  });
  const caret = active && "selectionStart" in active ? [active.selectionStart, active.selectionEnd] : null;
  // The signed-out notice (`signin`) isn't part of the view: it stays at the top across updates.
  const pinned = target.querySelector(":scope > .signed-out-wrap");
  // Lists and panes that scroll on their own (Needs you's) keep where they were.
  const scrolled = [...target.querySelectorAll(".todo-list, .todo-pane")].map((el) => [el.className.split(" ")[0], el.scrollTop]);
  const inPane = new Set([...kept.values()].filter((el) => el.closest(".todo-pane")));
  target.innerHTML = html;
  clocks(target);
  limitsSync(target);
  scrolled.forEach(([cls, top]) => { const el = target.querySelector(`.${cls}`); if (el) el.scrollTop = top; });
  if (pinned) target.prepend(pinned);
  kept.forEach((el, key) => {
    const fresh = [...target.querySelectorAll("[data-keep]")].find((n) => n.dataset.keep === key);
    if (fresh) {
      fresh.replaceWith(el);
      return;
    }
    if (el.dataset.keepAlways !== undefined) {
      const head = target.querySelector(".page-head");
      if (head) head.after(el); else target.prepend(el);
      return;
    }
    // A question card with his words in it whose question went (withdrawn, or the session asked a new one): the card
    // stays, with his words, saying so (sc-12196: a long answer vanished with its question). A new version of the same
    // question is no reason: its card starts with what he'd typed (the draft, below).
    const form = el.dataset.form;
    const again = form && [...target.querySelectorAll(".q-form[data-form]")].some((n) => n.dataset.form === form);
    if (!again && (el.classList.contains("is-withdrawn") || (el.matches(".q-form") && qWords(el)))) {
      qWithdrawn(el);
      const home = (inPane.has(el) && target.querySelector(".todo-pane")) || target.querySelector(".todo-pane, #chat-forms") || target;
      home.prepend(el);
      // His words shown whole, however long (measured once it's back on the page).
      el.querySelectorAll("textarea").forEach((t) => { if (t.value) { t.style.height = "auto"; t.style.height = `${t.scrollHeight + 2}px`; } });
    }
  });
  // Taking the card out and putting it back loses the focus: give it back, caret and all.
  if (active && active !== document.activeElement && target.contains(active)) {
    active.focus({ preventScroll: true });
    if (caret) try { active.setSelectionRange(caret[0], caret[1]); } catch { /* not a text field */ }
  }
}

// The count by Needs you in the sidebar: questions waiting on the viewer plus requests they may decide. Every change (the live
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
  const set = (counts) => {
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
    show("data-questions", "/needs-you", (now.questions ?? 0) + (now.approvals ?? 0));
    document.dispatchEvent(new CustomEvent("fleetlayer:counts", { detail: { questions: now.questions ?? 0, approvals: now.approvals ?? 0 } }));
  };
  // One question fewer (answered on this page), whatever the counts were.
  set.answered = () => set({ questions: Math.max(0, (now.questions ?? 1) - 1) });
  return set;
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
  // Views in a row drawn from a stale snapshot, each followed by another look a second later.
  let stale = 0;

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
  // Out of touch: a quiet "Reconnecting…" while it tries again, soon at first (1 s, then 2, 4, up to the usual 5),
  // and "Unreachable" only after 30 s of it (Nathan, 9 Dec: a blip shouldn't look like an outage). The server keeps
  // answering with what it last had for 30 s of the control plane's own trouble.
  let downSince = 0;
  let retry = null;
  let backoff = 1000;
  const UNREACHABLE = 30000;
  const down = () => {
    if (!downSince) downSince = Date.now();
    const long = Date.now() - downSince >= UNREACHABLE;
    state(long ? "off" : "retry", long ? "Unreachable" : "Reconnecting…");
    clearTimeout(retry);
    retry = setTimeout(() => tick(true), backoff);
    backoff = Math.min(backoff * 2, EVERY);
  };
  const up = () => {
    downSince = 0;
    backoff = 1000;
    clearTimeout(retry);
  };

  // `now`: asked for by the stream, so it goes even while the person is typing (their card is kept, focus and all).
  async function tick(now) {
    if (document.hidden) return;
    if (busy) { if (now) again = true; return; }
    const a = document.activeElement;
    if (!now && main.contains(a) && a.matches("button, input, textarea, a.btn") && !a.closest("[data-keep]")) return;
    // Something is being sent: the view waits until it's done. Swapping the page around a card takes it out and puts
    // it back, which starts its spinner over; an answer sets off several changes at once, so the spinner jumped back
    // again and again and looked frantic (Nathan, 8 and 9 Dec). It looks again, without a request, until it's sent.
    if (main.querySelector(".is-sending")) {
      setTimeout(() => tick(true), 300);
      return;
    }
    busy = true;
    try {
      // Needs you asks for the item that's open, whatever the page was first loaded with; the filter is the page's
      // to apply (every row comes, its card too).
      const url = new URL(main.dataset.refresh, location.href);
      if (todoOn()) {
        const item = todoItem();
        if (item) url.searchParams.set("item", item);
        else url.searchParams.delete("item");
        url.searchParams.delete("kind");
        url.searchParams.delete("where");
      }
      const res = await fetch(url.pathname + url.search, { credentials: "same-origin", headers: { Accept: "text/html" } });
      if (signin.out(res)) {
        if (signin.lost(null) === "notice") state("off", "Signed out");
        return;
      }
      // Access taken away: the page says so.
      if (res.status === 403) { location.reload(); return; }
      if (!res.ok) throw new Error(String(res.status));
      // A view drawn from a kept snapshot while a fresh one is read (Server-Timing's snapshot "stale"): look again in
      // a second, a few times, rather than waiting for the slow poll. Coming back to the tab after a while always gets
      // one, and the change that brought the person here may not be in it yet (Nathan, 12 Dec 2026).
      if (/snapshot;desc=stale/.test(res.headers.get("server-timing") || "") && stale < 5) {
        stale += 1;
        setTimeout(() => tick(true), 1000);
      } else {
        stale = 0;
      }
      // The questions, and the requests this person may decide: what the tab's count has besides them.
      const q = res.headers.get("x-fleetlayer-questions");
      const w = res.headers.get("x-fleetlayer-waiting");
      setCounts(q !== null && w !== null ? { questions: q, approvals: Number(w) - Number(q) } : { questions: q });
      const html = await res.text();
      // The open item has gone (answered elsewhere): the next one below it opens, never the first.
      const item = todoItem();
      if (item && !todoGoing.has(item)) {
        const t = document.createElement("template");
        t.innerHTML = html;
        const now = todoKeys(t.content).filter((k) => !todoGoing.has(k));
        if (!now.includes(item)) todoGo(todoNext(item, todoKeys(main), now));
      }
      // The callout from an action belongs to the first view only.
      if (html !== last) {
        const y = window.scrollY;
        swapKeeping(main, html);
        // The place, the filter and the answers on their way, as they were.
        todoApply();
        last = html;
        window.scrollTo(0, y);
        state("updated", "Live");
        setTimeout(() => state(streaming || !main.dataset.stream || !window.EventSource ? "on" : "retry", streaming || !main.dataset.stream || !window.EventSource ? "Live" : "Reconnecting…"), 900);
      } else if (streaming || !main.dataset.stream || !window.EventSource) {
        state("on", "Live");
      }
      up();
    } catch {
      down();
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
        if (!downSince) state("retry", "Reconnecting…");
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
      if (!downSince) state("retry", "Reconnecting…");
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
  let epoch = chat.dataset.epoch || "";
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

  // Framed in Chrome's side panel only the conversation scrolls (dashboard.css); everywhere else the page does.
  const page = document.documentElement;
  const box = document.body.classList.contains("framed") ? chat.querySelector(".chat-scroll") : null;
  const scroller = box || window;
  const scrollHeight = () => (box || page).scrollHeight;
  const atBottom = () => (box ? box.clientHeight + box.scrollTop : window.innerHeight + window.scrollY) >= scrollHeight() - 96;
  const toBottom = () => scroller.scrollTo(0, scrollHeight());
  const fetchJson = async (q) => {
    const res = await fetch(`${url}?${q}`, { credentials: "same-origin", headers: { Accept: "application/json" } });
    if (signin.out(res)) {
      signin.lost(null);
      throw new Error("signed out");
    }
    if (res.status === 403) {
      location.reload();
      throw new Error("no access");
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
      // Questions and the prompt end the conversation in its flow: a reader at the end stays there when they change.
      const endPinned = atBottom();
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
      if (endPinned && !atBottom()) toBottom();
      const stop = chat.querySelector(".composer-stop");
      if (stop) stop.hidden = !busy;
      // The working line (sc-12024), at the end of the conversation while the agent works: its parts set in place, so
      // the squares' light never starts over.
      const working = document.getElementById("chat-working");
      if (working) {
        const was = working.hidden;
        working.hidden = !data.working;
        working.dataset.elapsed = data.elapsed ?? "";
        working.dataset.at = String(Date.now());
        const tool = working.querySelector(".chat-working-tool");
        if (tool) {
          tool.hidden = !data.tool;
          const code = tool.querySelector("code");
          if (code && code.textContent !== (data.tool || "")) code.textContent = data.tool || "";
        }
        workingTime();
        if (endPinned && was && !working.hidden && !atBottom()) toBottom();
      }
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
  // The working line's time, counted from the turn's start every second, in the words the server uses.
  // The turn's time: the dashboard's count when it last said (data-elapsed), on by this page's clock since then, so a
  // browser whose clock differs from the agent's machine still shows the right time. A frozen demo's stays still.
  function workingTime() {
    const line = document.getElementById("chat-working");
    const out = line && line.querySelector(".chat-working-time");
    if (!out) return;
    const base = line.dataset.elapsed === "" ? NaN : Number(line.dataset.elapsed);
    out.hidden = line.hidden || Number.isNaN(base);
    if (out.hidden) return;
    const at = Number(line.dataset.at || 0) || (line.dataset.at = String(Date.now()), Date.now());
    const s = base + ("still" in line.dataset ? 0 : Math.max(0, Math.floor((Date.now() - at) / 1000)));
    const words = s < 60 ? `${s}s`
      : s < 3600 ? (s % 60 ? `${Math.floor(s / 60)}m ${s % 60}s` : `${s / 60}m`)
      : (s % 3600 < 60 ? `${Math.floor(s / 3600)}h` : `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`);
    const text = ` · ${words}`;
    if (out.textContent !== text) out.textContent = text;
  }
  setInterval(() => { if (!document.hidden) workingTime(); }, 1000);
  // Back in view: one look now, in place of the wait (never a second chain of looks beside the first).
  document.addEventListener("visibilitychange", () => {
    clearTimeout(timer);
    timer = null;
    if (!document.hidden) tick();
  });
  // A picture or a font that arrives after the page opened makes it taller: a reader at the newest message stays there.
  let stuck = false;
  scroller.addEventListener("scroll", () => {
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
    // A draft past one line takes the box's whole width, with the buttons on a row under it (as in ChatGPT and
    // Claude), and keeps that shape until it's emptied, so it never flips back and forth as it wraps.
    const shape = form.querySelector(".composer-box");
    const grow = () => {
      if (!box.value) shape.classList.remove("is-multiline");
      else if (!shape.classList.contains("is-multiline")) {
        const line = parseFloat(getComputedStyle(box).lineHeight) || 24;
        box.style.height = "auto";
        if (box.value.includes("\n") || box.scrollHeight > line * 1.6) shape.classList.add("is-multiline");
      }
      box.style.height = "auto";
      box.style.height = `${Math.min(box.scrollHeight, 240)}px`;
    };
    try { const d = localStorage.getItem(key); if (d && !box.value) box.value = d; } catch { /* private mode */ }
    grow();
    // On a phone the placeholder is "Message" alone: a session's name cut off mid-word is worse than none.
    const fullHint = box.placeholder;
    const narrow = window.matchMedia("(max-width: 30rem)");
    const fitHint = () => { box.placeholder = narrow.matches ? "Message" : fullHint; };
    fitHint();
    narrow.addEventListener("change", fitHint);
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
        if (signin.out(res)) {
          if (pending) pending.remove();
          if (saying && !box.value) { box.value = text; grow(); save(); }
          if (sending.length) { pics = sending.concat(pics); drawPics(); }
          if (signin.lost({ form, submitter: btn, resend: saying && !sending.length }) === "notice") tell(false, "You're signed out: sign in again above, and this message is still here.");
          return;
        }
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
      if (signin.out(res)) {
        if (signin.lost({ form: f, submitter: e.submitter, resend: true }) === "notice") show(false, "You're signed out: sign in again above.");
        return;
      }
      const data = await res.json().catch(() => ({ ok: false, words: "That didn't go through: reload the page and try again." }));
      ok = Boolean(data.ok);
      // Gone is the answer that it went (Nathan, 7 Dec: no "Sent." first); only a refusal is said.
      if (!ok) show(false, data.words || "That didn't go through: try again.");
    } catch {
      show(false, "That didn't go through: check your connection and try again.");
    } finally {
      if (ok) {
        // Answered: the form goes, and the card says what was chosen until the session shows another prompt or none.
        // Never the form left with its buttons switched off (sc-12723).
        answered = card.dataset.prompt;
        f.classList.remove("is-sending");
        const chose = (e.submitter && e.submitter.textContent.trim()) || "";
        f.remove();
        show(true, chose ? `You answered: ${chose}` : "You answered.");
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
  let earlier = chat.querySelector(".chat-older");
  let loading = false;
  async function loadOlder() {
    if (loading || !earlier || offset <= 0) return;
    loading = true;
    earlier.classList.add("is-loading");
    try {
      const data = await fetchJson(`before=${offset}&epoch=${encodeURIComponent(epoch)}`);
      const before = scrollHeight();
      rows.prepend(nodes(data.html));
      scroller.scrollBy(0, scrollHeight() - before);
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

  // A page sent before its conversation (sc-12016): the newest page of it is read here, in place of its outline, then
  // the chat goes on as any other. A read that fails says why, with Try again.
  const readTail = async () => {
    let res;
    try {
      res = await fetch(`${url}?tail=1`, { credentials: "same-origin", headers: { Accept: "application/json" } });
    } catch {
      throw { quiet: true };
    }
    if (signin.out(res)) {
      signin.lost(null);
      throw { quiet: false, message: "You're signed out." };
    }
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw { quiet: !data.refused, message: data.message || `The dashboard answered ${res.status}.` };
    return data;
  };
  async function start() {
    const outline = chat.querySelector(".chat-loading");
    if (outline) {
      let data;
      try {
        data = await readTail();
      } catch (e) {
        // A computer that didn't answer is said quietly, in the chat's middle; a refusal in an error box. The message
        // box below still sends either way.
        const note = document.createElement("div");
        if (e.quiet) {
          note.className = "chat-unread";
          note.innerHTML = `<h2>The conversation didn't load</h2><p></p><button type="button" class="btn btn-primary btn-sm">Try again</button>`;
          note.querySelector("p").textContent = `${chat.dataset.node || "Its computer"} didn't answer.`;
        } else {
          note.className = "chat-unread";
          note.innerHTML = `<p class="notice is-bad" role="alert"></p><button type="button" class="btn btn-sm">Try again</button>`;
          note.querySelector(".notice").textContent = `Couldn't read the conversation. ${e.message}`;
        }
        note.querySelector("button").addEventListener("click", () => { note.remove(); outline.hidden = false; start(); });
        outline.hidden = true;
        outline.after(note);
        return;
      }
      epoch = data.epoch || "";
      offset = Number(data.offset || 0);
      busy = Boolean(data.busy);
      outline.remove();
      rows.removeAttribute("aria-busy");
      rows.append(nodes(data.html || ""));
      if (offset > 0) {
        earlier = document.createElement("p");
        earlier.className = "chat-older";
        earlier.innerHTML = `<a class="btn btn-sm" href="${location.pathname}?before=${offset}">Earlier messages</a>`;
        rows.before(earlier);
      } else if (rows.children.length) {
        const start = document.createElement("p");
        start.className = "chat-start";
        start.textContent = "The start of the conversation.";
        rows.before(start);
      } else {
        const empty = document.createElement("p");
        empty.className = "empty chat-empty";
        empty.textContent = "Nothing said yet.";
        rows.after(empty);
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
  }
  start();
})();

// Signing out forgets the drafts this browser kept for unsent messages, so the next person here never sees them.
document.addEventListener("submit", (e) => {
  if (!e.target.matches('form[action="/_/logout"]')) return;
  try {
    Object.keys(localStorage).filter((k) => k.startsWith("fleetlayer-draft:")).forEach((k) => localStorage.removeItem(k));
  } catch { /* private mode */ }
  signin.forget();
});

// Questions (sc-10503): a card agents' questions are answered on, on the Questions page and a session's page, and the
// prompt cards on the Questions page. Send waits until every question has an answer; words written for a single
// choice replace the option ticked, and ticking an option clears them, so what's sent is what's shown. Dismiss (a
// submit button of its own, `dismiss=1`) ends a question unanswered and is never held back. Why an answer wasn't
// taken shows on the card; a taken one goes at once, unless the control plane said something of it (its session had
// ended and was resumed with the answer), which stays on the card in its place until the live view moves it to
// "Answered recently".
(() => {
  const ready = (f) => {
    if (f.classList.contains("is-sending")) return;
    // A lone step (sc-10984): Done sends at once, with any words; the box's arrow sends the words alone.
    if (f.matches("[data-one-click]")) {
      const note = f.querySelector("[data-step-send]");
      if (note) note.disabled = !f.querySelector("textarea")?.value.trim();
      return;
    }
    const send = f.querySelector(".prompt-send button:not(.q-dismiss)");
    if (!send) return;
    send.disabled = ![...f.querySelectorAll("fieldset[data-q]")].every(
      (q) => q.querySelector("input:checked") || [...q.querySelectorAll("textarea")].some((t) => t.value.trim()),
    );
  };
  const all = () => document.querySelectorAll("form.q-answer").forEach((f) => {
    // The draft of an answer typed here before (a reload, a new version of the question): back in its boxes once.
    const card = f.closest(".q-form");
    if (card && !card.dataset.drafted) {
      card.dataset.drafted = "1";
      if (qRestoreDraft(card)) card.dataset.dirty = "1";
    }
    ready(f);
  });
  qBringBack();
  all();
  new MutationObserver(all).observe(document.body, { childList: true, subtree: true });

  const touched = (e) => {
    const f = e.target.closest("form");
    const keep = e.target.closest("[data-keep]");
    if (!f || !keep) return;
    keep.dataset.dirty = "1";
    if (!f.matches("form.q-answer")) {
      if (keep.classList.contains("is-withdrawn")) qSaveDraft(keep);
      return;
    }
    const q = e.target.closest("fieldset[data-q]");
    if (q && e.target.matches("textarea") && e.target.value.trim()) {
      q.querySelectorAll('input[type="radio"]').forEach((r) => { r.checked = false; });
    } else if (q && e.target.matches('input[type="radio"]') && e.target.checked) {
      q.querySelectorAll("textarea").forEach((t) => { t.value = ""; });
    }
    ready(f);
    qSaveDraft(f.closest(".q-form"));
  };
  document.addEventListener("input", touched);
  document.addEventListener("change", touched);

  // A withdrawn question's card (qWithdrawn): send his answer to the session as a message, copy it, or let it go.
  document.addEventListener("click", async (e) => {
    const b = e.target.closest?.("[data-w-send], [data-w-copy], [data-w-discard]");
    const card = b?.closest(".is-withdrawn");
    if (!card) return;
    const said = card.querySelector(".q-withdrawn-said");
    const tell = (ok, words) => { said.textContent = words; said.classList.toggle("is-bad", !ok); };
    if (b.hasAttribute("data-w-discard")) {
      qClearDraft(card);
      card.remove();
      return;
    }
    const text = qAnswerText(card);
    if (b.hasAttribute("data-w-copy")) {
      try { await navigator.clipboard.writeText(text); tell(true, "Copied."); } catch { tell(false, "Couldn't copy: select the words and copy them yourself."); }
      return;
    }
    if (b.classList.contains("is-busy")) return;
    b.classList.add("is-busy");
    tell(true, "");
    const csrf = document.querySelector('.todo-pane input[name="csrf"], form[action$="/say"] input[name="csrf"]')?.value || card.querySelector('input[name="csrf"]')?.value || "";
    try {
      const res = await fetch(card.dataset.say, { method: "POST", body: new URLSearchParams({ csrf, text }), credentials: "same-origin", headers: { Accept: "application/json" } });
      const data = await res.json().catch(() => ({ ok: false }));
      if (data.ok) {
        qClearDraft(card);
        card.querySelector("form")?.remove();
        card.querySelector(".q-withdrawn-actions")?.remove();
        const note = card.querySelector(".q-withdrawn-note");
        note.classList.replace("is-warn", "is-ok");
        note.querySelector(".notice-text").textContent = `Sent to ${card.dataset.asker || "the session"} as a message.`;
        delete card.dataset.dirty;
        setTimeout(() => card.remove(), 6000);
      } else {
        tell(false, data.words || "That didn't go through: try again, or copy your answer.");
      }
    } catch {
      tell(false, "That didn't go through: check your connection, or copy your answer.");
    } finally {
      b.classList.remove("is-busy");
    }
  });
  // Typing an answer tells the asking session's plugin, at most every 20 seconds and with no words, so its agent
  // can't withdraw or replace the question under the person without --force (sc-12196).
  const typedAt = new Map();
  document.addEventListener("input", (e) => {
    const f = e.target.closest?.("form.q-answer");
    if (!f || !e.target.matches("textarea")) return;
    const now = Date.now();
    if (now - (typedAt.get(f.action) || 0) < 20000) return;
    typedAt.set(f.action, now);
    const csrf = f.querySelector('input[name="csrf"]')?.value || "";
    fetch(f.action + "/typing", { method: "POST", body: new URLSearchParams({ csrf }) }).catch(() => {});
  });
  // Enter sends the answer being typed and Shift+Enter starts a new line, as in the session's message box (Nathan,
  // 12 Dec; it was Cmd+Enter before). Cmd+Enter and Ctrl+Enter still send.
  document.addEventListener("keydown", (e) => {
    if (e.defaultPrevented || e.key !== "Enter" || e.shiftKey || e.altKey || e.isComposing || !e.target.matches?.("textarea")) return;
    const f = e.target.closest?.("form.q-answer, .todo-item .chat-prompt form, form.todo-say");
    if (!f) return;
    e.preventDefault();
    // The box's own arrow first: in a prompt, the words go with their option, never the first option.
    const send = e.target.closest?.(".box")?.querySelector(".box-send:not([disabled])") || f.querySelector('[data-step-send]:not([disabled])') || f.querySelector('button[type="submit"]:not([name="dismiss"]):not([disabled])');
    if (send) f.requestSubmit(send);
  });

  // Needs you's sessions at their usage limit (todo/limits.rs, sc-13059): each tick goes to the control plane at once.
  // A machine's tick ticks every session on it; a session's tick keeps its machine's in step.
  document.addEventListener("change", async (e) => {
    const box = e.target;
    const f = box.closest?.("form.todo-limits-list");
    if (!f || box.type !== "checkbox") return;
    const note = f.querySelector(".todo-limits-note");
    const csrf = f.querySelector('input[name="csrf"]')?.value || "";
    const on = box.checked;
    const sessions = box.dataset.machine
      ? [...f.querySelectorAll("input[data-session]")].filter((x) => x.dataset.node === box.dataset.machine && x.checked !== on)
      : [box];
    for (const x of sessions) x.checked = on;
    limitsSync(f);
    note.textContent = "";
    note.classList.remove("is-bad");
    for (const x of sessions) {
      let data;
      try {
        const body = new URLSearchParams({ csrf, node: x.dataset.node, sessionId: x.dataset.session, on: on ? "1" : "0" });
        const res = await fetch(f.getAttribute("action"), { method: "POST", body, credentials: "same-origin", headers: { Accept: "application/json" } });
        data = await res.json().catch(() => ({ ok: false }));
      } catch {
        data = { ok: false };
      }
      if (!data.ok) {
        x.checked = !on;
        limitsSync(f);
        note.textContent = data.words || "That didn't go through: try again.";
        note.classList.add("is-bad");
        return;
      }
    }
  });

  // Needs you's box for anything else to tell the agent (Nathan, 9 Dec): a message it reads next. The item stays
  // until it's answered, so the box empties and says it went.
  document.addEventListener("submit", async (e) => {
    const f = e.target;
    if (!f.matches("form.todo-say")) return;
    e.preventDefault();
    if (f.classList.contains("is-sending")) return;
    const say = f.querySelector(".todo-say-note");
    const box = f.querySelector("textarea");
    const button = f.querySelector('button[type="submit"]');
    f.classList.add("is-sending");
    button.classList.add("is-busy");
    const body = new URLSearchParams(new FormData(f));
    say.textContent = "";
    // The spinner shows until the message is taken (Nathan, 9 Dec: he waits to see it went), then the next one opens
    // (this one stays in the list); refused, it stays here with why and the words.
    const was = f.closest(".todo-item")?.dataset.item;
    const failed = (words) => {
      say.textContent = words;
      say.classList.add("is-bad");
    };
    try {
      const res = await fetch(f.getAttribute("action"), { method: "POST", body, credentials: "same-origin", headers: { Accept: "application/json" } });
      if (signin.out(res)) {
        signin.lost({ form: f, submitter: button, resend: true });
      } else {
        const data = await res.json().catch(() => ({ ok: false, words: "That didn't go through: reload the page and try again." }));
        if (data.ok) {
          box.value = "";
          delete f.dataset.dirty;
          f.querySelector('input[name="resume"]')?.remove();
          say.classList.remove("is-bad");
          say.textContent = "Sent.";
          // A follow-up on something done stays on it: there's no next one to go to.
          if (todoOn() && was && !("stay" in f.dataset)) todoOnward(false, was);
        } else {
          // The session has ended: the next press of Send resumes it with these words, which the server can read.
          if (data.resume && !f.querySelector('input[name="resume"]')) {
            const r = document.createElement("input");
            r.type = "hidden";
            r.name = "resume";
            r.value = "1";
            f.append(r);
          }
          failed(data.words || "That didn't go through: try again.");
        }
      }
    } catch {
      failed("That didn't go through: check your connection and try again.");
    } finally {
      f.classList.remove("is-sending");
      button.classList.remove("is-busy");
    }
  });

  // Approve and Deny on Needs you: the pressed button's spinner until the decision is taken, then the next one opens
  // without a page load; refused, the request stays with why.
  document.addEventListener("submit", async (e) => {
    const f = e.target;
    if (!todoOn() || !f.matches(".todo-item form.row-actions")) return;
    e.preventDefault();
    if (f.classList.contains("is-sending")) return;
    const body = new URLSearchParams(new FormData(f, e.submitter));
    const was = f.closest(".todo-item").dataset.item;
    const pressed = e.submitter;
    f.classList.add("is-sending");
    pressed?.classList.add("is-busy");
    let ok = false;
    let words = "";
    try {
      const res = await fetch(f.getAttribute("action"), { method: "POST", body, credentials: "same-origin", headers: { Accept: "application/json" } });
      if (signin.out(res)) {
        signin.lost(null);
        words = "You're signed out: sign in again, then decide it.";
      } else {
        const data = await res.json().catch(() => ({ ok: false, words: "That didn't go through: reload the page and try again." }));
        ok = Boolean(data.ok);
        words = data.words || "That didn't go through: try again.";
      }
    } catch {
      words = "That didn't go through: check your connection and try again.";
    } finally {
      f.classList.remove("is-sending");
      pressed?.classList.remove("is-busy");
    }
    if (ok) {
      setCounts.answered();
      todoOnward(true, was);
    } else {
      todoBack(was, words);
    }
  });

  document.addEventListener("submit", async (e) => {
    const f = e.target;
    if (!f.matches("form.q-answer, .todo-item .chat-prompt form")) return;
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
    // On Needs you, the spinner until the answer is taken, then the next one opens (Nathan, 9 Dec: he waits to see it
    // went through); refused, it stays with why and the words.
    const was = todoOn() ? f.closest(".todo-item")?.dataset.item : null;
    let ok = false;
    let out = false;
    let note = "";
    try {
      const res = await fetch(f.getAttribute("action"), { method: "POST", body, credentials: "same-origin", headers: { Accept: "application/json" } });
      if (signin.out(res)) {
        out = true;
        // The controls are still off here (the form is sending): back on first, so what's typed is read and kept.
        controls.forEach((el) => { el.disabled = false; });
        if (signin.lost({ form: f, submitter: e.submitter, resend: true }) === "notice") show(false, "You're signed out: sign in again above. Your answer is still here.");
      } else {
        const data = await res.json().catch(() => ({ ok: false, words: "That didn't go through: reload the page and try again." }));
        ok = Boolean(data.ok);
        note = ok && typeof data.note === "string" ? data.note : "";
        // Gone is the answer that it went (Nathan, 7 Dec: no "Sent." first); only a refusal is said.
        if (!ok) show(false, data.words || "That didn't go through: try again.");
      }
    } catch {
      show(false, "That didn't go through: check your connection and try again.");
    } finally {
      f.classList.remove("is-sending");
      pressed?.classList.remove("is-busy");
      if (ok) {
        // Answered: it goes at once (Nathan, 7 Dec: it used to sit there until the next live update), and the counts
        // that named it go down.
        if (keep) delete keep.dataset.dirty;
        qClearDraft(card);
        // What the control plane said of it (its session had ended and was resumed with it) stays in its place.
        if (note) {
          f.remove();
          show(true, note);
        } else {
          card.remove();
        }
        document.querySelectorAll("#q-waiting .count").forEach((c) => {
          const n = Number(c.textContent) - 1;
          if (n > 0) c.textContent = String(n);
          else c.remove();
        });
        setCounts.answered();
        if (was) todoOnward(true, was);
      } else {
        controls.forEach((el) => { el.disabled = false; });
        if (!out && pressed && pressed.textContent.trim() === "Send") pressed.textContent = "Send again";
        ready(f);
      }
    }
  });
})();

// A command with a Copy button (first_run.rs): copies it, says so for two seconds, and selects the text instead when
// the browser won't copy (an http:// page that isn't localhost).
document.addEventListener("click", async (e) => {
  const b = e.target.closest("button[data-copy]");
  if (!b) return;
  const label = b.textContent;
  try {
    await navigator.clipboard.writeText(b.dataset.copy);
    b.textContent = b.dataset.copied || label;
    setTimeout(() => { b.textContent = label; }, 2000);
  } catch {
    const code = b.parentElement.querySelector("code");
    if (code) getSelection().selectAllChildren(code);
  }
});

// Every handler is in place by now: put back what was typed before a trip through sign-in, and send again what may go.
signin.restore();

// Sessions' Change settings panel (Nathan, 8 Dec 2026): the filter narrows the list as you type and never drops a tick;
// the count says how many ticked sessions it hides; Select shown, Only selected and Clear act on what's listed; and the
// line by Apply says what will change before it's pressed. The live view keeps the panel once it's touched
// (data-keep, marked dirty here too, since the three buttons fire no input event).
(() => {
  const n = (k, one, many) => `${k} ${k === 1 ? one : many}`;
  const sync = (panel) => {
    const input = panel.querySelector("[data-pick-filter]");
    const words = (input ? input.value : "").trim().toLowerCase().split(/\s+/).filter(Boolean);
    const only = panel.dataset.only === "1";
    let ticked = 0;
    let hidden = 0;
    const items = [...panel.querySelectorAll(".pick-item")];
    for (const it of items) {
      const box = it.querySelector('input[type="checkbox"]');
      const shown = words.every((w) => (it.dataset.text || "").includes(w)) && (!only || box.checked);
      it.hidden = !shown;
      if (box.checked) {
        ticked += 1;
        if (!shown) hidden += 1;
      }
    }
    const count = panel.querySelector("[data-pick-count]");
    if (count) count.innerHTML = `<b>${ticked}</b> of ${items.length} selected`;
    const note = panel.querySelector("[data-pick-hidden]");
    if (note) {
      note.textContent = hidden ? `${hidden} selected not shown` : "";
      note.hidden = !hidden;
    }
    const onlyBtn = panel.querySelector('[data-pick="only"]');
    if (onlyBtn) onlyBtn.setAttribute("aria-pressed", String(only));
    // Each setting not left at Keep, as its segment names it.
    const changes = [...panel.querySelectorAll('.settings-set input[type="radio"]:checked')]
      .filter((r) => r.value !== "")
      .map((r) => r.dataset.label);
    const say = panel.querySelector("[data-pick-say]");
    if (say) {
      say.textContent = !ticked
        ? "Tick sessions and pick a setting."
        : !changes.length
          ? `${n(ticked, "session", "sessions")} ticked: pick a setting to change.`
          : `${n(ticked, "session", "sessions")}: ${changes.join(" and ")} now.`;
    }
    const apply = panel.querySelector("[data-pick-apply]");
    if (apply) {
      apply.textContent = ticked ? `Apply to ${n(ticked, "session", "sessions")}` : "Apply";
      // Nothing to apply until a session is ticked and a setting differs from Keep.
      apply.disabled = !ticked || !changes.length;
    }
  };
  const all = () => document.querySelectorAll("section.settings").forEach(sync);
  all();
  new MutationObserver(all).observe(document.body, { childList: true, subtree: true });
  document.addEventListener("input", (e) => {
    const panel = e.target.closest?.("section.settings");
    if (panel) sync(panel);
  });
  document.addEventListener("change", (e) => {
    const panel = e.target.closest?.("section.settings");
    if (panel) sync(panel);
  });
  // Enter in the filter filters; it doesn't send the form.
  document.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && e.target.matches?.("[data-pick-filter]")) e.preventDefault();
  });
  document.addEventListener("click", (e) => {
    const b = e.target.closest?.("section.settings [data-pick]");
    if (!b) return;
    const panel = b.closest("section.settings");
    panel.dataset.dirty = "1";
    const shown = [...panel.querySelectorAll(".pick-item")].filter((it) => !it.hidden);
    if (b.dataset.pick === "shown") shown.forEach((it) => { it.querySelector("input").checked = true; });
    if (b.dataset.pick === "none") panel.querySelectorAll(".pick-item input").forEach((x) => { x.checked = false; });
    if (b.dataset.pick === "only") panel.dataset.only = panel.dataset.only === "1" ? "" : "1";
    sync(panel);
  });
})();

// An invitation sent from the panel (src/panel.rs): tell the panel which agent has the tab now, so it puts the tab in
// that agent's group. Only to Fleetlayer for Chrome's own pages, never to whatever framed this.
{
  const invited = document.querySelector("body.framed [data-invited]");
  // Only to Fleetlayer for Chrome (src/panel.rs's EXTENSION_IDS): the store's build has an ID of its own (sc-12065).
  const EXTENSION_IDS = ["mmlmfjhmonkocbjadbfplnigmagldckm", "lamdjhdobhfnkjjnodkjlibipgeeafig"];
  const framer = location.ancestorOrigins?.[0];
  const ours = EXTENSION_IDS.map((id) => `chrome-extension://${id}`).includes(framer);
  if (invited && window.parent !== window && ours) {
    window.parent.postMessage(
      {
        type: "fleetlayer.invited",
        session: invited.dataset.invited,
        tabId: Number(invited.dataset.tab),
        url: invited.dataset.url,
      },
      framer,
    );
  }
}

// In Fleetlayer for Chrome's side panel (body.framed, src/panel.rs), a link to another page opens in a tab of its own,
// so the panel stays on the session the person is chatting with. Links within the page (older messages) stay here.
if (document.body.classList.contains("framed")) {
  document.addEventListener("click", (e) => {
    const a = e.target.closest("a[href]");
    if (!a || a.target || e.defaultPrevented || e.button !== 0) return;
    const u = new URL(a.href, location.href);
    if (u.origin === location.origin && u.pathname === location.pathname) return;
    e.preventDefault();
    window.open(u.href, "_blank", "noopener");
  });
}

// A page's tab bar (sc-11572): the left and right arrows move between its tabs, Home and End to the ends.
document.addEventListener("keydown", (e) => {
  const bar = e.target instanceof Element && e.target.closest(".tabbar");
  if (!bar || !["ArrowLeft", "ArrowRight", "Home", "End"].includes(e.key)) return;
  const tabs = [...bar.querySelectorAll("a")];
  const i = tabs.indexOf(e.target);
  if (i < 0) return;
  const next = { ArrowLeft: i - 1, ArrowRight: i + 1, Home: 0, End: tabs.length - 1 }[e.key];
  const to = tabs[(next + tabs.length) % tabs.length];
  e.preventDefault();
  to.focus();
  to.scrollIntoView({ block: "nearest", inline: "nearest" });
});

// Details on a session's page is a sheet over the dimmed conversation: a click outside it or Escape closes it.
(() => {
  const d = document.querySelector(".session-details");
  if (!d) return;
  document.addEventListener("click", (e) => { if (d.open && !d.contains(e.target)) { d.open = false; e.preventDefault(); } }, true);
  document.addEventListener("keydown", (e) => { if (d.open && e.key === "Escape") { d.open = false; d.querySelector("summary").focus(); } });
})();

// New session: a blank name is the machine's next one (claude-3), and a blank folder a new one named after the session,
// ~/fleetlayer/<name>, the same rule as fleetlayer_protocol::scratch::folder (sc-12518). The placeholders follow what's
// typed and the harness chosen.
(() => {
  const folder = (tab) => {
    const name = tab.trim().toLowerCase().replace(/[^\p{L}\p{N}._-]+/gu, "-").replace(/^[.-]+/, "").replace(/-+$/, "").slice(0, 64);
    return `~/fleetlayer/${name || "session"}`;
  };
  const follow = (form) => {
    let tabs = {};
    try { tabs = JSON.parse(form.dataset.defaultTabs || "{}") || {}; } catch { tabs = {}; }
    const harness = form.elements.harness?.value || form.dataset.firstHarness || "claude";
    const next = tabs[harness] || `${harness}-1`;
    form.elements.tab.placeholder = next;
    form.elements.cwd.placeholder = `New folder: ${folder(form.elements.tab.value || next)}`;
  };
  const on = (e) => {
    const form = e.target instanceof Element && e.target.closest(".new-session-form[data-default-tabs]");
    if (form && (e.target.name === "tab" || e.target.name === "harness")) follow(form);
  };
  document.addEventListener("input", on);
  document.addEventListener("change", on);
})();

// How long ago something was asked (Needs you's rows and open item): the exact time in the tooltip, in this browser's
// time zone, set when the pointer reaches it, so a live update's fresh rows need nothing.
(() => {
  const exact = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });
  const local = (e) => {
    const t = e.target.closest && e.target.closest("[data-asked]");
    if (!t || t.dataset.local) return;
    const d = new Date(t.dataset.asked);
    if (Number.isNaN(d.getTime())) return;
    t.title = exact.format(d);
    t.dataset.local = "1";
  };
  document.addEventListener("mouseover", local);
  document.addEventListener("focusin", local);
})();

// A form marked data-save-on-change (the overflow account's cap) saves only once one of its inputs changed from what it
// showed. (Not data-dirty: Needs you's forms use that for a draft being typed.)
(() => {
  const sync = (form) => {
    const changed = [...form.querySelectorAll("input:not([type=hidden])")].some((i) => i.value !== i.defaultValue);
    form.querySelectorAll("button").forEach((b) => { b.disabled = !changed; });
  };
  const on = (e) => { const f = e.target.closest && e.target.closest("form[data-save-on-change]"); if (f) sync(f); };
  document.addEventListener("input", on);
  document.addEventListener("toggle", (e) => e.target.querySelectorAll && e.target.querySelectorAll("form[data-save-on-change]").forEach(sync), true);
  document.querySelectorAll("form[data-save-on-change]").forEach(sync);
})();

// Prose quotes curled, as the server curls the pages it sends (fleetlayer_web::typeset, sc-13341): the text this script
// draws itself (notices, button words, a card's "You answered this…"). Code, inputs and scripts stay straight, and so
// does any word that looks like code. The same rules as the phone apps' typeset().
const TS_RAW = "code, pre, kbd, samp, textarea, script, style, input, [contenteditable]";
function typeset(text, before = null) {
  if (!/['"]/.test(text)) return text;
  let out = "", code = false, fence = false, command = false;
  const codeWord = (i) => {
    let s = i, e = i;
    while (s > 0 && !/\s/.test(text[s - 1])) s--;
    while (e < text.length && !/\s/.test(text[e])) e++;
    const w = text.slice(s, e);
    return w.startsWith("-") || /[{}[\]<>=/\\|$]/.test(w);
  };
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (text.startsWith("```", i)) {
      if (!code || fence) { code = !code; fence = code; }
      out += "```"; i += 2; continue;
    }
    if (c === "`" && !fence) code = !code;
    else if (c === "\n") command = false;
    else if (!code && !command && text.startsWith("fleetlayer ", i) && (i === 0 || /[\s(“"']/.test(text[i - 1])) && /[a-z]/.test(text[i + 11] || "")) command = true;
    if ((c === "'" || c === '"') && !code && !command && !codeWord(i)) {
      const b = i === 0 ? before : text[i - 1];
      const opens = b == null || /[\s([{—–\-/“‘]/.test(b);
      out += c === '"' ? (opens ? "“" : "”") : (opens && text[i + 1] && !/\s/.test(text[i + 1]) ? "‘" : "’");
    } else out += c;
  }
  return out;
}
function typesetIn(root) {
  if (root.nodeType === Node.TEXT_NODE) {
    if (!root.parentElement?.closest(TS_RAW)) { const t = typeset(root.data); if (t !== root.data) root.data = t; }
    return;
  }
  if (root.nodeType !== Node.ELEMENT_NODE || root.closest(TS_RAW)) return;
  const walk = document.createTreeWalker(root, NodeFilter.SHOW_TEXT, { acceptNode: (n) => (n.parentElement?.closest(TS_RAW) ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT) });
  for (let n = walk.nextNode(); n; n = walk.nextNode()) { const t = typeset(n.data); if (t !== n.data) n.data = t; }
}
new MutationObserver((changes) => {
  for (const m of changes) {
    if (m.type === "characterData") typesetIn(m.target);
    else m.addedNodes.forEach(typesetIn);
  }
}).observe(document.body, { childList: true, subtree: true, characterData: true });
