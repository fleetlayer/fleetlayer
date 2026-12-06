// Fleetlayer's password-manager keep-out for agents' tabs: see QUIET_AUTOFILL in browser_bridge.rs.
(() => {
  if (globalThis.__fleetlayerQuiet) return;
  const marks = [["data-1p-ignore", ""], ["data-lpignore", "true"], ["data-bwignore", ""]];
  const fields = "input, textarea, select";
  const state = { on: true, agentUntil: 0 };
  // What each field had before it was marked, put back when the marks come off.
  const before = new WeakMap();
  const mark = el => {
    if (!before.has(el)) before.set(el, marks.map(([k]) => el.getAttribute(k)));
    for (const [k, v] of marks) if (el.getAttribute(k) !== v) el.setAttribute(k, v);
  };
  const unmark = el => {
    const was = before.get(el);
    if (!was) return;
    before.delete(el);
    marks.forEach(([k], i) => { if (was[i] === null) el.removeAttribute(k); else el.setAttribute(k, was[i]); });
  };
  const watch = root => observer.observe(root, { childList: true, subtree: true, attributes: true, attributeFilter: marks.map(m => m[0]) });
  // Open shadow roots too: a component's fields are inside its own.
  const shadows = new WeakSet();
  const within = (node, f) => {
    if (node.nodeType !== 1 && node.nodeType !== 11) return;
    if (node.nodeType === 1 && node.matches(fields)) f(node);
    node.querySelectorAll(fields).forEach(f);
    for (const el of [node, ...node.querySelectorAll("*")]) {
      const root = el.shadowRoot;
      if (!root) continue;
      if (!shadows.has(root)) { shadows.add(root); watch(root); }
      within(root, f);
    }
  };
  const set = on => {
    if (state.on === on) return;
    state.on = on;
    if (document.documentElement) within(document.documentElement, on ? mark : unmark);
  };
  const observer = new MutationObserver(records => {
    if (!state.on) return;
    for (const r of records) {
      if (r.type === "attributes") { if (r.target.matches(fields)) mark(r.target); }
      else r.addedNodes.forEach(n => within(n, mark));
    }
  });
  watch(document);
  // A page that adds a field and focuses it in the same task (a React autofocus) focuses it before the observer
  // hears of it: the field is marked as it takes focus, before a password manager's own focus listener runs (this
  // one is the window's, at document start).
  const focused = e => {
    if (!state.on) return;
    const el = e.composedPath ? e.composedPath()[0] : e.target;
    if (el && el.nodeType === 1 && el.matches(fields)) mark(el);
  };
  addEventListener("focus", focused, true);
  addEventListener("focusin", focused, true);
  const person = e => {
    if (!e.isTrusted || !state.on || Date.now() < state.agentUntil) return;
    set(false);
    try { globalThis.__fleetlayerPerson?.(""); } catch {}
  };
  addEventListener("pointerdown", person, true);
  addEventListener("keydown", person, true);
  globalThis.__fleetlayerQuiet = { set, agent: ms => { state.agentUntil = Date.now() + ms; set(true); } };
  if (document.documentElement) within(document.documentElement, mark);
})();
