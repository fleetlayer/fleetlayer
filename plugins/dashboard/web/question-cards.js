// The question cards' own part of the dashboard's script, loaded just before dashboard.js (both deferred, so in
// order), which uses what's here: the draft of an answer kept in this browser, and the card of a question that left
// while it was being answered, withdrawn (sc-12196) or answered somewhere else (sc-12965).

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
function qAnswerText(card, withdrawn = true) {
  const parts = [];
  card.querySelectorAll("fieldset[data-q]").forEach((q) => {
    const asked = q.querySelector(".prompt-q")?.textContent.trim() || "";
    const picked = [...q.querySelectorAll("input:checked")].map((i) => i.closest("label")?.querySelector(".prompt-label")?.textContent.trim()).filter(Boolean);
    const own = [...q.querySelectorAll("textarea")].map((t) => t.value.trim()).filter(Boolean);
    const said = [...picked, ...own].join("\n");
    if (said) parts.push(asked ? `${asked}\n${said}` : said);
  });
  if (!withdrawn) return parts.join("\n\n");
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

// The card of a question answered somewhere else while it was open here (sc-12965): the Done list's copy of the
// answer (`data-done-of`, the card's `data-form`) in place of the form, and where it was answered. What he'd typed
// here can still be copied; nothing can be sent, since the question has its answer.
function qAnswered(card, done) {
  if (card.classList.contains("is-answered")) return;
  const mine = qWords(card) ? qAnswerText(card, false) : "";
  qClearDraft(card);
  card.classList.remove("is-withdrawn");
  card.classList.add("is-answered");
  card.dataset.keep = `answered:${card.dataset.keep.replace(/^withdrawn:/, "")}`;
  card.dataset.dirty = "1";
  card.dataset.mine = mine;
  card.querySelector("form")?.remove();
  card.querySelectorAll(".q-ended, .q-withdrawn, .q-withdrawn-note").forEach((n) => n.remove());
  const note = document.createElement("div");
  note.className = "notice is-ok q-withdrawn-note";
  note.setAttribute("role", "status");
  note.innerHTML = '<p class="notice-text"></p>';
  note.querySelector(".notice-text").textContent = done.dataset.doneNote || "You answered this somewhere else.";
  (card.querySelector(".prompt-head") || card.firstElementChild)?.after(note);
  const answer = document.createElement("div");
  answer.className = "q-answered";
  done.querySelectorAll(".todo-done > :not(h2, .todo-done-when)").forEach((n) => answer.append(n.cloneNode(true)));
  note.after(answer);
  const bar = document.createElement("div");
  bar.className = "q-withdrawn";
  bar.innerHTML = '<div class="q-withdrawn-actions"></div><p class="q-withdrawn-said" aria-live="polite"></p>';
  const actions = bar.firstElementChild;
  if (mine) actions.insertAdjacentHTML("beforeend", '<button type="button" class="btn btn-sm" data-w-copy>Copy what you typed here</button>');
  actions.insertAdjacentHTML("beforeend", '<button type="button" class="btn btn-sm btn-ghost" data-w-discard>Close</button>');
  card.append(bar);
}
// The card's answer in a page's Done list (Needs you's, which every Needs you view carries).
const qDoneOf = (root, card) => card.dataset.form && root.querySelector(`.todo-item[data-done-of="${CSS.escape(card.dataset.form)}"]`);
// A card that went as withdrawn may have been answered a moment before: the answer reaches the history just after the
// question leaves its session, so one view can miss it. And a session's page has no Done list. So look once more, in
// Needs you's, a moment later.
function qLookAgain(card) {
  setTimeout(async () => {
    if (!card.isConnected || !card.classList.contains("is-withdrawn")) return;
    try {
      const res = await fetch("/needs-you?view=done", { credentials: "same-origin", headers: { Accept: "text/html" } });
      if (!res.ok) return;
      const t = document.createElement("template");
      t.innerHTML = await res.text();
      const done = qDoneOf(t.content, card);
      if (done && card.isConnected && card.classList.contains("is-withdrawn")) qAnswered(card, done);
    } catch { /* it stays withdrawn */ }
  }, 1500);
}

// After a reload: the cards of questions withdrawn under him, with his words, where they were (Needs you; a session's
// page for its own questions), unless the question is back.
const Q_WITHDRAWN_DAYS = 7; // and every draft's
// oxlint-disable-next-line no-unused-vars -- dashboard.js calls it, once the page is set up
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
    // Answered since (on the phone, say): it says so instead.
    const done = qDoneOf(document, card);
    if (done) qAnswered(card, done); else qLookAgain(card);
    card.querySelectorAll("textarea").forEach((t) => { if (t.value) { t.style.height = "auto"; t.style.height = `${t.scrollHeight + 2}px`; } });
  }
}
