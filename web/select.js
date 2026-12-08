// Fleetlayer's select (web/select.css has its look). Served by every service at /_/select.js
// (fleetlayer_web::SELECT_SCRIPT), so no page shows the browser's own select (Nathan, 8 Dec 2026).
//
// Every `<select class="input">` (one choice, not `multiple`) gets a field and a list drawn beside it, now and whenever
// one is added later. The native select stays in the page, hidden: the form sends it, and a page's scripts read it,
// set it (`.value`, `.selectedIndex`) and listen for its `input` and `change`, which a pick that changes the value fires
// as the browser would. Without this script the select still looks like Fleetlayer's (web/select.css).
//
// The field is a WAI-ARIA select-only combobox: the focus stays on it. A click, ↓, ↑, Enter, Space, Home or End opens
// the list on the chosen option, and typing jumps to the first option starting with what was typed. Open, the arrow
// keys, Page Up, Page Down, Home and End move, Enter or Space picks, and Escape, Tab, a click outside or leaving the
// field closes it without a change (Escape in a dialog closes only the list).
(() => {
  "use strict";
  if (window.fleetlayerSelect) return;

  const PROTO = HTMLSelectElement.prototype;
  const VALUE = Object.getOwnPropertyDescriptor(PROTO, "value");
  const INDEX = Object.getOwnPropertyDescriptor(PROTO, "selectedIndex");
  const POPOVER = typeof HTMLElement.prototype.showPopover === "function";
  const GAP = 4;
  const EDGE = 8;
  let seq = 0;

  function enhance(sel) {
    if (sel.dataset.flSelect || sel.multiple || sel.size > 1) return;
    sel.dataset.flSelect = "1";
    const id = sel.id ? `${sel.id}-fl` : `fl-select-${++seq}`;

    const trigger = document.createElement("div");
    trigger.className = `${sel.className} select-trigger`;
    trigger.id = `${id}-field`;
    trigger.setAttribute("role", "combobox");
    trigger.setAttribute("aria-haspopup", "listbox");
    trigger.setAttribute("aria-expanded", "false");
    trigger.setAttribute("aria-controls", `${id}-list`);
    // The chosen option's text, over a hidden copy of every option's text that only sizes the field (as wide as its
    // longest option, as a native select, and no wider than its container).
    const box = document.createElement("span");
    box.className = "select-box";
    const value = document.createElement("span");
    value.className = "select-value";
    box.append(value);
    trigger.append(box);

    const list = document.createElement("div");
    list.className = "select-list";
    list.id = `${id}-list`;
    list.setAttribute("role", "listbox");
    list.tabIndex = -1;
    if (POPOVER) list.popover = "manual";
    else list.hidden = true;

    // Its name: the label's text (the `.label` or first span of a label around it, or a label for its id), else the
    // select's own aria-label or title.
    const names = [];
    for (const l of sel.labels || []) {
      const part = l.contains(sel) ? l.querySelector(":scope > .label, :scope > span") : l;
      if (!part) continue;
      if (!part.id) part.id = `${id}-label${names.length}`;
      names.push(part.id);
    }
    if (names.length) {
      trigger.setAttribute("aria-labelledby", names.join(" "));
      list.setAttribute("aria-labelledby", names.join(" "));
    } else {
      const name = sel.getAttribute("aria-label") || sel.title;
      if (name) {
        trigger.setAttribute("aria-label", name);
        list.setAttribute("aria-label", name);
      }
    }
    if (sel.hasAttribute("aria-describedby")) trigger.setAttribute("aria-describedby", sel.getAttribute("aria-describedby"));

    sel.classList.add("select-native");
    sel.tabIndex = -1;
    sel.setAttribute("aria-hidden", "true");
    sel.after(trigger, list);

    let items = []; // {el, opt}
    let active = -1;
    let open = false;
    let typed = "";
    let typedAt = 0;

    const build = () => {
      list.replaceChildren();
      box.replaceChildren(value);
      items = [];
      active = -1;
      const add = (opt) => {
        if (opt.hidden) return;
        const el = document.createElement("div");
        el.className = "select-option";
        el.id = `${id}-o${items.length}`;
        el.setAttribute("role", "option");
        el.textContent = opt.label || opt.text;
        if (opt.disabled || opt.parentElement?.disabled) el.setAttribute("aria-disabled", "true");
        el.dataset.i = items.length;
        const sizer = document.createElement("span");
        sizer.className = "select-sizer";
        sizer.setAttribute("aria-hidden", "true");
        sizer.textContent = el.textContent;
        box.append(sizer);
        items.push({ el, opt });
        list.append(el);
      };
      for (const child of sel.children) {
        if (child.tagName === "OPTGROUP") {
          const g = document.createElement("div");
          g.className = "select-group";
          g.setAttribute("role", "presentation");
          g.textContent = child.label;
          list.append(g);
          for (const o of child.children) if (o.tagName === "OPTION") add(o);
        } else if (child.tagName === "OPTION") add(child);
      }
      sync();
      if (open) setActive(chosen() >= 0 ? chosen() : first());
    };

    const chosen = () => items.findIndex((it) => it.opt.selected);

    const sync = () => {
      const i = chosen();
      for (const [n, it] of items.entries()) it.el.setAttribute("aria-selected", n === i ? "true" : "false");
      const opt = i >= 0 ? items[i].opt : null;
      value.textContent = opt ? opt.label || opt.text : "";
      trigger.classList.toggle("is-placeholder", !!opt && opt.value === "" && sel.required);
      const disabled = sel.disabled;
      trigger.tabIndex = disabled ? -1 : 0;
      if (disabled) trigger.setAttribute("aria-disabled", "true");
      else trigger.removeAttribute("aria-disabled");
      if (sel.getAttribute("aria-invalid") === "true") trigger.setAttribute("aria-invalid", "true");
      if (disabled && open) close();
    };

    const setActive = (i, scroll = true) => {
      if (active >= 0 && items[active]) items[active].el.classList.remove("is-active");
      active = i;
      if (i < 0 || !items[i]) {
        trigger.removeAttribute("aria-activedescendant");
        return;
      }
      items[i].el.classList.add("is-active");
      trigger.setAttribute("aria-activedescendant", items[i].el.id);
      if (scroll) items[i].el.scrollIntoView({ block: "nearest" });
    };

    // The option `step` away from `from` (clamped to the list), or the nearest one that can be picked; -1 for none.
    const enabled = (n) => n >= 0 && n < items.length && !items[n].el.hasAttribute("aria-disabled");
    const move = (from, step) => {
      const dir = step > 0 ? 1 : -1;
      const t = Math.max(0, Math.min(items.length - 1, from + step));
      for (let n = t; n >= 0 && n < items.length; n += dir) if (enabled(n)) return n;
      for (let n = t - dir; n !== from && n >= 0 && n < items.length; n -= dir) if (enabled(n)) return n;
      return enabled(from) ? from : -1;
    };
    const first = () => move(-1, 1);
    const last = () => move(items.length, -1);

    const place = () => {
      const r = trigger.getBoundingClientRect();
      list.style.minWidth = `${r.width}px`;
      list.style.maxHeight = "";
      const natural = Math.min(list.scrollHeight + 2, parseFloat(getComputedStyle(list).maxHeight) || 288);
      const below = innerHeight - r.bottom - GAP - EDGE;
      const above = r.top - GAP - EDGE;
      const down = below >= natural || below >= above;
      list.classList.toggle("is-above", !down);
      list.style.maxHeight = `${Math.max(96, Math.min(natural, down ? below : above))}px`;
      if (down) {
        list.style.top = `${r.bottom + GAP}px`;
        list.style.bottom = "auto";
      } else {
        list.style.top = "auto";
        list.style.bottom = `${innerHeight - r.top + GAP}px`;
      }
      const w = list.offsetWidth;
      list.style.left = `${Math.max(EDGE, Math.min(r.left, innerWidth - w - EDGE))}px`;
    };

    const outside = (e) => {
      if (!trigger.contains(e.target) && !list.contains(e.target)) close();
    };
    const reflow = (e) => {
      if (e.type === "scroll" && list.contains(e.target)) return;
      if (!trigger.isConnected) return close();
      place();
    };

    const show = (at) => {
      if (open || sel.disabled) return;
      sync();
      open = true;
      trigger.setAttribute("aria-expanded", "true");
      if (POPOVER) list.showPopover();
      else list.hidden = false;
      place();
      const i = chosen();
      setActive(at ?? (enabled(i) ? i : first()));
      document.addEventListener("pointerdown", outside, true);
      addEventListener("scroll", reflow, true);
      addEventListener("resize", reflow);
    };

    function close() {
      if (!open) return;
      open = false;
      trigger.setAttribute("aria-expanded", "false");
      setActive(-1);
      if (POPOVER) {
        if (list.matches(":popover-open")) list.hidePopover();
      } else list.hidden = true;
      document.removeEventListener("pointerdown", outside, true);
      removeEventListener("scroll", reflow, true);
      removeEventListener("resize", reflow);
    }

    const pick = (i) => {
      const it = items[i];
      if (!it || it.el.hasAttribute("aria-disabled")) return;
      const changed = !it.opt.selected;
      INDEX.set.call(sel, it.opt.index);
      if (sel.getAttribute("aria-invalid") !== "true") trigger.removeAttribute("aria-invalid");
      sync();
      close();
      if (changed) {
        sel.dispatchEvent(new Event("input", { bubbles: true }));
        sel.dispatchEvent(new Event("change", { bubbles: true }));
      }
    };

    // Type-ahead: the first option after the active one that starts with what was typed in the last half second (one
    // letter typed again cycles through the options starting with it).
    const typeahead = (key) => {
      const now = Date.now();
      typed = now - typedAt > 500 ? key : typed + key;
      typedAt = now;
      const q = typed.toLowerCase();
      const same = q.length > 1 && [...q].every((c) => c === q[0]);
      const needle = same ? q[0] : q;
      const from = open ? active : chosen();
      const start = same || q.length === 1 ? from + 1 : Math.max(from, 0);
      for (let n = 0; n < items.length; n++) {
        const i = (start + n) % items.length;
        const it = items[i];
        if (!it.el.hasAttribute("aria-disabled") && it.el.textContent.trim().toLowerCase().startsWith(needle)) return i;
      }
      return -1;
    };

    trigger.addEventListener("keydown", (e) => {
      if (sel.disabled) return;
      const k = e.key;
      if (!open) {
        if (["ArrowDown", "ArrowUp", "Enter", " ", "Home", "End"].includes(k)) {
          e.preventDefault();
          show(k === "Home" ? first() : k === "End" ? last() : undefined);
        } else if (k.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) {
          const i = typeahead(k);
          show(i >= 0 ? i : undefined);
        }
        return;
      }
      const page = Math.max(1, Math.floor(list.clientHeight / 36) - 1);
      switch (k) {
        case "ArrowDown":
          e.preventDefault();
          setActive(move(active, 1));
          break;
        case "ArrowUp":
          e.preventDefault();
          if (e.altKey) pick(active);
          else setActive(move(active, -1));
          break;
        case "PageDown":
          e.preventDefault();
          setActive(move(active, page));
          break;
        case "PageUp":
          e.preventDefault();
          setActive(move(active, -page));
          break;
        case "Home":
          e.preventDefault();
          setActive(first());
          break;
        case "End":
          e.preventDefault();
          setActive(last());
          break;
        case "Enter":
          e.preventDefault();
          pick(active);
          break;
        case " ":
          e.preventDefault();
          if (Date.now() - typedAt < 500) {
            const i = typeahead(" ");
            if (i >= 0) setActive(i);
          } else pick(active);
          break;
        case "Escape":
          // Only the list closes, not a dialog around it.
          e.preventDefault();
          e.stopPropagation();
          close();
          break;
        case "Tab":
          close();
          break;
        default:
          if (k.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) {
            const i = typeahead(k);
            if (i >= 0) setActive(i);
          }
      }
    });

    trigger.addEventListener("click", () => {
      if (sel.disabled) return;
      trigger.focus(); // Safari doesn't focus what it clicks.
      if (open) close();
      else show();
    });
    trigger.addEventListener("blur", () => close());
    // A press in the list keeps the focus on the field, so the list doesn't close before the pick.
    list.addEventListener("mousedown", (e) => e.preventDefault());
    list.addEventListener("click", (e) => {
      const el = e.target.closest(".select-option");
      if (el) pick(Number(el.dataset.i));
    });
    list.addEventListener("mousemove", (e) => {
      const el = e.target.closest(".select-option");
      if (el && !el.hasAttribute("aria-disabled") && Number(el.dataset.i) !== active) setActive(Number(el.dataset.i), false);
    });

    // A label around it or for it focuses the field; a click on the field or the list inside a label doesn't also
    // "click" the hidden select.
    for (const l of sel.labels || []) {
      l.addEventListener("click", (e) => {
        if (!sel.dataset.flSelect) return;
        e.preventDefault();
        if (!trigger.contains(e.target) && !list.contains(e.target) && !sel.disabled) trigger.focus();
      });
    }

    // A required select left empty: the browser can't point at the hidden select, so the field shows it.
    sel.addEventListener("invalid", (e) => {
      e.preventDefault();
      trigger.setAttribute("aria-invalid", "true");
      if (!document.activeElement?.matches(".select-trigger[aria-invalid='true']")) trigger.focus();
    });

    // When something else changes the select (a page's script, the browser restoring a form, a reset), the field follows.
    for (const [prop, d] of [["value", VALUE], ["selectedIndex", INDEX]]) {
      Object.defineProperty(sel, prop, {
        configurable: true,
        get() {
          return d.get.call(this);
        },
        set(v) {
          d.set.call(this, v);
          sync();
        },
      });
    }
    sel.addEventListener("change", sync);
    sel.form?.addEventListener("reset", () => setTimeout(sync));
    addEventListener("pageshow", sync);
    new MutationObserver(build).observe(sel, {
      childList: true,
      subtree: true,
      characterData: true,
      attributes: true,
      attributeFilter: ["disabled", "selected", "label", "hidden", "aria-invalid", "required"],
    });

    build();
  }

  const scan = (root) => {
    if (root.nodeType !== 1) return;
    if (root.matches("select.input")) enhance(root);
    for (const s of root.querySelectorAll("select.input")) enhance(s);
  };

  const start = () => {
    scan(document.documentElement);
    new MutationObserver((records) => {
      for (const r of records) for (const n of r.addedNodes) scan(n);
    }).observe(document.documentElement, { childList: true, subtree: true });
  };

  window.fleetlayerSelect = { enhance };
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start);
  else start();
})();
